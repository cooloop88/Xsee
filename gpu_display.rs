//! gpu_display.rs —— GPU 显示管线：把 BGRA 图像画到 HWND 的 DX12 swap chain。
//!
//! 用全屏三角形 + 硬件线性采样（gpu_display.hlsl）替代 GDI 的 StretchDIBits。
//! 缩放/平移只改 UV；图像上传一次驻留显存，之后每帧只画一个三角形。
//! 初始化失败一律返回 Err（无 CPU 兜底，见 GPU 迁移方案 P0）。
//!
//! 这是 P1 显示管线底座：先提供可独立验证的显示能力，随后把画布切过来。

use std::mem::{ManuallyDrop, zeroed};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Foundation::{HANDLE, HWND, RECT, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice2, IDCompositionDesktopDevice, IDCompositionTarget, IDCompositionVisual2,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIAdapter, IDXGIFactory1, IDXGIFactory2, IDXGISwapChain1,
    IDXGISwapChain3,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Interface, PCSTR};

const VS_HLSL: &str = include_str!("gpu_display.hlsl");
const RTV_COUNT: u32 = 2;

struct Event(HANDLE);
unsafe impl Send for Event {}
unsafe impl Sync for Event {}

struct ImgTex {
    res: ID3D12Resource,
    up: ID3D12Resource,   // 常驻 UPLOAD 暂存：尺寸不变只重写内容，不再每帧新建
    srv: D3D12_CPU_DESCRIPTOR_HANDLE,
    row_pitch: u32,
    res_w: u32,
    res_h: u32,
}

/// 一条显示管线，绑定一个 HWND。
pub struct Display {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    swap: IDXGISwapChain3,
    // DComp 三件套必须留在结构里：visual 是 root，target 把 visual 绑到 HWND，
    // device 持有整张图；任何一个提前 drop 都会让合成层消失。
    _dcomp: IDCompositionDesktopDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual2,
    /// 合成层当前是否摆在窗口上。模态浮层要输入时必须收起来，见 `set_visible`。
    vis: bool,
    fence: ID3D12Fence,
    event: Event,
    fence_val: AtomicU64,
    rtv_heap: ID3D12DescriptorHeap,
    srv_heap: ID3D12DescriptorHeap,
    rs: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    alloc: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    img: Option<ImgTex>,        // t0：GDI 整窗 UI
    /// t1：编辑链直接交付的显存结果缓冲。显示链只建 SRV，不再从 CPU 上传主图。
    main: Option<crate::gpu_session::GpuImage>,
    main_srv: D3D12_CPU_DESCRIPTOR_HANDLE,
    /// b0：几何常量。走 root CBV 而不是 root 32bit constants——后者在这条链上
    /// 实测根本没送到 pixel shader（imgr 恒为 0，主图矩形永不命中、整块黑，
    /// 而 t0 的 descriptor table 一切正常）。CBV 是标准做法，一次稳定。
    cb: crate::dx12::Buf,
    shared: Arc<crate::dx12::Shared>,
    srv_size: u32,
    rtv_size: u32,
    w: u32,
    h: u32,
}

fn hr(label: &str) -> impl Fn(windows::core::Error) -> String + '_ {
    move |e| format!("{label}: {e}")
}

fn compile_shader(src: &str, name: &str, entry: &str, target: &str) -> Result<ID3DBlob, String> {
    unsafe {
        let mut code: Option<ID3DBlob> = None;
        let mut err: Option<ID3DBlob> = None;
        let cn = std::ffi::CString::new(name).unwrap_or_default();
        let ce = std::ffi::CString::new(entry).unwrap_or_default();
        let ct = std::ffi::CString::new(target).unwrap_or_default();
        D3DCompile(
            src.as_ptr() as *const core::ffi::c_void,
            src.len(),
            PCSTR(cn.as_ptr() as *const u8),
            None,
            None,
            PCSTR(ce.as_ptr() as *const u8),
            PCSTR(ct.as_ptr() as *const u8),
            0,
            0,
            &mut code,
            Some(&mut err),
        )
        .map_err(hr("D3DCompile"))?;
        code.ok_or_else(|| "compile: null blob".into())
    }
}

impl Display {
    /// 在 hwnd 上建 swap chain + 显示管线。失败返回 Err。
    pub fn new(hwnd: HWND, w: u32, h: u32) -> Result<Self, String> {
        unsafe {
            // 关键：显示链必须复用编辑链那台 device（dx12::shared）。
            // 两台独立 device 的显存资源不能互通，主图就无法从编辑结果纹理直接采样，
            // 只会退化成「回读整幅 → CPU → 再上传」——那正是要拆掉的链路。
            let shared = crate::dx12::shared().ok_or("no shared device for display")?;
            let device: ID3D12Device = shared.dev.device.clone();
            // factory 必须取 device 所在那块卡的：CreateDXGIFactory1 给的是系统默认卡，
            // 双显卡机上与编辑链 device 不同卡时，composition swap chain 会建出来却不
            // 上屏（整窗黑，但 Present 全部返回成功）。
            // 注意 ID3D12Device **不实现** IDXGIDevice（cast 直接 E_NOINTERFACE，已实测），
            // 唯一可靠的取卡方式是拿 device 的 LUID 去 adapter 列表里对。
            let luid = device.GetAdapterLuid();
            let f0: IDXGIFactory1 = CreateDXGIFactory1().map_err(hr("CreateDXGIFactory1"))?;
            let mut adapter: Option<IDXGIAdapter> = None;
            for i in 0..32u32 {
                let Ok(a) = f0.EnumAdapters(i) else { break };
                if a.GetDesc().map(|d| d.AdapterLuid == luid).unwrap_or(false) {
                    adapter = Some(a);
                    break;
                }
            }
            let adapter = adapter.ok_or("no adapter matches device luid")?;
            let factory: IDXGIFactory1 = adapter.GetParent().map_err(hr("GetParent(factory)"))?;

            let qd = D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                Priority: 0,
                Flags: D3D12_COMMAND_QUEUE_FLAGS(0),
                NodeMask: 0,
            };
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&qd).map_err(hr("CreateCommandQueue"))?;

            let factory2: IDXGIFactory2 = factory.cast().map_err(hr("factory2 cast"))?;
            let w = w.max(1);
            let h = h.max(1);
            // composition swap chain 的三条硬约束（MS 文档 + 实测）：
            // Scaling 必须 STRETCH（NONE 非法），SwapEffect 必须 FLIP_SEQUENTIAL，
            // 作为 DComp visual 的内容 AlphaMode 必须 PREMULTIPLIED。
            // 试过换成 CreateSwapChainForHwnd 直接挂窗口：整窗全黑（连 GDI 画的顶栏
            // 都看不到），这条路在这台机器上不通，仍走 composition + DComp。
            let mut scd: DXGI_SWAP_CHAIN_DESC1 = zeroed();
            scd.Width = w;
            scd.Height = h;
            scd.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
            scd.SampleDesc = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
            scd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
            scd.BufferCount = RTV_COUNT;
            scd.Scaling = DXGI_SCALING_STRETCH;
            scd.SwapEffect = DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL;
            scd.AlphaMode = DXGI_ALPHA_MODE_PREMULTIPLIED;
            let swap1: IDXGISwapChain1 = factory2
                .CreateSwapChainForComposition(&queue, &scd, None)
                .map_err(hr("CreateSwapChainForComposition"))?;
            let swap: IDXGISwapChain3 = swap1.cast().map_err(hr("swap3 cast"))?;

            // 把 swap chain 作为 visual 的内容挂到窗口的合成层上：GDI 画的 UI 与
            // GPU 层共存（ForHwnd 会独占客户区，实测整窗变黑，不能用）。
            // 第一个参数必须是 composition 设备或 NULL——传 ID3D12Device 会
            // E_NOINTERFACE（不支持此接口），显示层根本建不起来。
            // DComp 的 renderingDevice 只影响 CreateSurface/CreateVirtualSurface 这两条
            // 分配路径；这里的内容是现成 swap chain，不涉及那两条，传 None 即可。
            // （D3D12 device 拿不到 IDXGIDevice，硬传反而直接 E_NOINTERFACE 建不起来。）
            let dcomp: IDCompositionDesktopDevice =
                DCompositionCreateDevice2(None::<&windows::core::IUnknown>)
                    .map_err(hr("DCompositionCreateDevice2"))?;
            let visual: IDCompositionVisual2 = dcomp.CreateVisual().map_err(hr("CreateVisual"))?;
            visual.SetContent(&swap).map_err(hr("SetContent"))?;
            let target: IDCompositionTarget = dcomp
                .CreateTargetForHwnd(hwnd, true)
                .map_err(hr("CreateTargetForHwnd"))?;
            target.SetRoot(&visual).map_err(hr("SetRoot"))?;
            dcomp.Commit().map_err(hr("Commit"))?;

            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAGS(0)).map_err(hr("CreateFence"))?;
            let event = Event(CreateEventW(None, false, false, None).map_err(hr("CreateEventW"))?);
            // root CBV 要求 256 字节对齐，一次开 256 就够放 48 字节的常量。
            let cb = shared.dev.upload(256).map_err(|e| format!("cb upload: {e}"))?;

            let rtv_heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: RTV_COUNT,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAGS(0),
                    NodeMask: 0,
                })
                .map_err(hr("CreateDescriptorHeap(RTV)"))?;
            let rtv_size = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV);

            let srv_heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 2,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(hr("CreateDescriptorHeap(SRV)"))?;
            let srv_size = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);

            // root signature：t0/t1 两张 SRV（一个 table）+ root constants(b0) + 采样器(s0)
            let ranges = [D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                NumDescriptors: 2,
                BaseShaderRegister: 0,
                RegisterSpace: 0,
                OffsetInDescriptorsFromTableStart: 0,
            }];
            let mut params: [D3D12_ROOT_PARAMETER; 2] = zeroed();
            params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
            params[0].Anonymous.DescriptorTable = D3D12_ROOT_DESCRIPTOR_TABLE {
                NumDescriptorRanges: 1,
                pDescriptorRanges: ranges.as_ptr(),
            };
            params[0].ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
            // b0：12 个 32bit（imgr.xyzw + crop.xyzw + winWH.xy + mainWH.xy）。
            // 走 root CBV，不走 32BIT_CONSTANTS：后者实测没送进 shader。
            params[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_CBV;
            params[1].Anonymous.Descriptor = D3D12_ROOT_DESCRIPTOR {
                ShaderRegister: 0,
                RegisterSpace: 0,
            };
            params[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
            let static_sampler = D3D12_STATIC_SAMPLER_DESC {
                Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                MipLODBias: 0.0,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
                BorderColor: D3D12_STATIC_BORDER_COLOR_TRANSPARENT_BLACK,
                MinLOD: 0.0,
                MaxLOD: 0.0,
                ShaderRegister: 0,
                RegisterSpace: 0,
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            };
            let rsd = D3D12_ROOT_SIGNATURE_DESC {
                NumParameters: 2,
                pParameters: params.as_ptr(),
                NumStaticSamplers: 1,
                pStaticSamplers: &static_sampler,
                Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
            };
            let mut sig_blob: Option<ID3DBlob> = None;
            let mut sig_err: Option<ID3DBlob> = None;
            D3D12SerializeRootSignature(&rsd, D3D_ROOT_SIGNATURE_VERSION_1, &mut sig_blob, Some(&mut sig_err))
                .map_err(hr("D3D12SerializeRootSignature"))?;
            let sig_blob = sig_blob.ok_or("serialize: null blob")?;
            let rs: ID3D12RootSignature = device
                .CreateRootSignature(0, slice_blob(&sig_blob))
                .map_err(hr("CreateRootSignature"))?;

            let vs = compile_shader(VS_HLSL, "gpu_display.hlsl", "vs", "vs_5_1")?;
            let ps = compile_shader(VS_HLSL, "gpu_display.hlsl", "ps", "ps_5_1")?;
            let pso = build_pso(&device, &rs, &vs, &ps)?;

            let alloc: ID3D12CommandAllocator = device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .map_err(hr("CreateCommandAllocator"))?;
            let list: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                .map_err(hr("CreateCommandList"))?;
            list.Close().map_err(hr("Close(init)"))?;

            let mut d = Self {
                device, queue, swap, _dcomp: dcomp, _target: target, _visual: visual,
                vis: true,
                fence, event, fence_val: AtomicU64::new(0),
                rtv_heap, srv_heap, rs, pso, alloc, list,                 img: None, main: None,
                main_srv: D3D12_CPU_DESCRIPTOR_HANDLE { ptr: 0 },
                cb,
                shared, srv_size, rtv_size, w, h,
            };
            d.build_rtvs()?;
            Ok(d)
        }
    }

    /// 收起 / 恢复合成层。
    ///
    /// DComp visual 是挂在窗口上的独立合成层，它盖得住同一窗口的原生子窗口
    /// （`ui::field` 建的 EDIT——另存为面板的路径栏和文件名框）。面板本体是 GDI
    /// 画进位图的，所以看得见；输入框是子窗口，就被压在下面：症状正是
    /// 「面板弹出了，却打不进字、上面也不显示路径」（2026-11-26）。
    /// 收起 = 把 visual 挪出屏幕，窗口自己的 GDI 内容（含子窗口）才露出来。
    pub fn set_visible(&mut self, on: bool) {
        if self.vis == on {
            return;
        }
        self.vis = on;
        unsafe {
            if on {
                let _ = self._target.SetRoot(&self._visual);
            } else {
                // 解绑 root：这一层彻底退出合成，窗口只剩自己的 GDI 内容，
                // 原生 EDIT 子窗口（路径栏 / 文件名框）也就露在上面了。
                let _ = self._target.SetRoot(None);
            }
            let _ = self._dcomp.Commit();
        }
    }

    /// 当前 swap chain 尺寸（逻辑像素），供调用方判断是否要 resize。
    pub fn size(&self) -> (u32, u32) {
        (self.w, self.h)
    }

    fn build_rtvs(&mut self) -> Result<(), String> {
        unsafe {
            let start = self.rtv_heap.GetCPUDescriptorHandleForHeapStart();
            for i in 0..RTV_COUNT {
                let back: ID3D12Resource = self.swap.GetBuffer(i).map_err(hr("GetBuffer"))?;
                let h = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + (i * self.rtv_size) as usize };
                self.device.CreateRenderTargetView(&back, None, h);
            }
        }
        Ok(())
    }

    pub fn resize(&mut self, w: u32, h: u32) -> Result<(), String> {
        if w == 0 || h == 0 || (w == self.w && h == self.h) {
            return Ok(());
        }
        unsafe {
            self.wait()?;
            self.swap
                .ResizeBuffers(RTV_COUNT, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0))
                .map_err(hr("ResizeBuffers"))?;
            self.build_rtvs()?;
            self.w = w;
            self.h = h;
        }
        Ok(())
    }

    /// 上传一张 BGRA8 图像到 GPU 纹理（w*h*4 字节），常驻显存；尺寸不变只重写内容。
    pub fn set_image(&mut self, bgra: &[u8], w: u32, h: u32) -> Result<(), String> {
        if w == 0 || h == 0 || bgra.len() < (w as usize) * (h as usize) * 4 {
            return Err("set_image: bad args".into());
        }
        unsafe {
            self.wait()?;
            let bytes_per_row = w * 4;
            let row_pitch = (bytes_per_row + 255) & !255;
            let total = (row_pitch * h) as u64;

            // 纹理与上传暂存常驻复用：1080p 每帧重建是两块 8MB 分配，是"抖/涩"的来源。
            let reuse = self.img.as_ref().map(|t| t.res_w == w && t.res_h == h).unwrap_or(false);
            if !reuse {
                let mut up_opt: Option<ID3D12Resource> = None;
                self.device
                    .CreateCommittedResource(
                        &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
                        D3D12_HEAP_FLAG_NONE,
                        &D3D12_RESOURCE_DESC {
                            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER, Alignment: 0,
                            Width: total, Height: 1, DepthOrArraySize: 1, MipLevels: 1,
                            Format: DXGI_FORMAT_UNKNOWN,
                            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR, Flags: D3D12_RESOURCE_FLAG_NONE,
                        },
                        D3D12_RESOURCE_STATE_GENERIC_READ,
                        None,
                        &mut up_opt,
                    )
                    .map_err(hr("CreateCommittedResource(upload)"))?;
                let up = up_opt.ok_or("upload: null")?;

                let mut tex_opt: Option<ID3D12Resource> = None;
                self.device
                    .CreateCommittedResource(
                        &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                        D3D12_HEAP_FLAG_NONE,
                        &D3D12_RESOURCE_DESC {
                            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D, Alignment: 0,
                            Width: w as u64, Height: h, DepthOrArraySize: 1, MipLevels: 1,
                            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN, Flags: D3D12_RESOURCE_FLAG_NONE,
                        },
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        None,
                        &mut tex_opt,
                    )
                    .map_err(hr("CreateCommittedResource(texture)"))?;
                let tex = tex_opt.ok_or("texture: null")?;

                let srv = self.srv_heap.GetCPUDescriptorHandleForHeapStart();
                self.device.CreateShaderResourceView(
                    &tex,
                    Some(&D3D12_SHADER_RESOURCE_VIEW_DESC {
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, PlaneSlice: 0, ResourceMinLODClamp: 0.0 },
                        },
                    }),
                    srv,
                );
                self.img = Some(ImgTex { res: tex, up, srv, row_pitch, res_w: w, res_h: h });
            }

            let t = self.img.as_mut().ok_or("img: null")?;
            let mut ptr = std::ptr::null_mut();
            t.up.Map(0, None, Some(&mut ptr)).map_err(hr("Map(upload)"))?;
            for y in 0..h as usize {
                let src = bgra.as_ptr().add(y * bytes_per_row as usize);
                let dst = (ptr as *mut u8).add(y * t.row_pitch as usize);
                // DIB 的 alpha 字节是 0；预乘 alpha 合成下整层会透明。逐像素补成不透明。
                for x in 0..w as usize {
                    let p = src.add(x * 4);
                    let q = dst.add(x * 4);
                    *q = *p;
                    *q.add(1) = *p.add(1);
                    *q.add(2) = *p.add(2);
                    *q.add(3) = 255;
                }
            }
            t.up.Unmap(0, None);

            self.alloc.Reset().map_err(hr("alloc.Reset"))?;
            self.list.Reset(&self.alloc, None).map_err(hr("list.Reset"))?;
            // 复用路径上面 transition 记进了旧 list，Reset 会清掉——必须在 Reset 之后重记。
            if reuse {
                transition(&self.list, &t.res, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
            }
            let src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(t.up.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            Width: w, Height: h, Depth: 1, RowPitch: t.row_pitch,
                        },
                    },
                },
            };
            let dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(t.res.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            self.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            transition(&self.list, &t.res, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
            self.list.Close().map_err(hr("Close(set_image)"))?;
            self.submit()?;
        }
        Ok(())
    }

    /// 主图 t1 不再从 CPU 上传：直接给编辑链交付的显存结果建一个 SRV。
    /// 同一帧重复调用只换句柄，不重建 descriptor、不占系统内存。
    pub fn set_main_gpu(&mut self, img: crate::gpu_session::GpuImage) -> Result<(), String> {
        if img.w == 0 || img.h == 0 {
            return Err("set_main_gpu: bad size".into());
        }
        let same = self.main.as_ref()
            .is_some_and(|m| m.w == img.w && m.h == img.h && m.ready == img.ready);
        if !same {
            unsafe {
                let start = self.srv_heap.GetCPUDescriptorHandleForHeapStart();
                let srv = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + self.srv_size as usize };
                // **只能是 structured，不能是 typed**：编辑链的 bgra_out 是用
                // `Format: UNKNOWN` 建的 UAV 缓冲（dx12::buffer）。D3D12 规定 typed
                // buffer SRV 要求资源本身创建时就带同一个格式；拿 UNKNOWN 的缓冲配
                // `Format: B8G8R8A8_UNORM` 建 SRV 非法，采样结果未定义——实测就是
                // 主图整块纯黑，而 UI 层（真 Texture2D）照常显示。改成 stride=4 的
                // structured buffer，shader 侧按 uint 取出手动解包 BGRA。
                self.device.CreateShaderResourceView(
                    &img.res,
                    Some(&D3D12_SHADER_RESOURCE_VIEW_DESC {
                        Format: DXGI_FORMAT_UNKNOWN,
                        ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                            Buffer: D3D12_BUFFER_SRV {
                                FirstElement: 0,
                                NumElements: img.w * img.h,
                                StructureByteStride: 4,
                                Flags: D3D12_BUFFER_SRV_FLAGS(0),
                            },
                        },
                    }),
                    srv,
                );
                self.main_srv = srv;
            }
        }
        self.main = Some(img);
        Ok(())
    }

    /// 把当前图像画到 swap chain 并 Present。
    /// imgr: 主图显示窗口矩形(l,t,r,b)；crop: 覆盖裁剪源 uv(l,t,w,h)。
    pub fn present(&mut self, imgr: [f32; 4], crop: [f32; 4]) -> Result<(), String> {
        if self.img.is_none() || self.main.is_none() {
            return Ok(());
        }
        // b0 的 12 个 float：imgr(4) + crop(4) + winWH(2) + mainWH(2)。
        let (mw, mh, ready) = {
            let m = self.main.as_ref().ok_or("present: no gpu image")?;
            (m.w, m.h, m.ready)
        };
        let consts: [u32; 12] = [
            imgr[0].to_bits(), imgr[1].to_bits(), imgr[2].to_bits(), imgr[3].to_bits(),
            crop[0].to_bits(), crop[1].to_bits(), crop[2].to_bits(), crop[3].to_bits(),
            (self.w as f32).to_bits(), (self.h as f32).to_bits(),
            (mw as f32).to_bits(), (mh as f32).to_bits(),
        ];
        // 显示队列在 draw 前等编辑链这次结果写完；present 完再回信号，
        // 编辑链下次写同一块 bgra_out 前会等这条队列读完。
        self.shared.wait_cross(&self.queue, ready)?;
        unsafe {
            self.alloc.Reset().map_err(hr("alloc.Reset"))?;
            self.list.Reset(&self.alloc, None).map_err(hr("list.Reset"))?;

            let back_idx = self.swap.GetCurrentBackBufferIndex();
            let back: ID3D12Resource = self.swap.GetBuffer(back_idx).map_err(hr("GetBuffer"))?;
            transition(&self.list, &back, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET);
            let rtv = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: self.rtv_heap.GetCPUDescriptorHandleForHeapStart().ptr + (back_idx * self.rtv_size) as usize,
            };
            self.list.OMSetRenderTargets(1, Some(&rtv), false, None);

            let vp = D3D12_VIEWPORT {
                TopLeftX: 0.0, TopLeftY: 0.0, Width: self.w as f32, Height: self.h as f32,
                MinDepth: 0.0, MaxDepth: 1.0,
            };
            self.list.RSSetViewports(&[vp]);
            self.list.RSSetScissorRects(&[RECT { left: 0, top: 0, right: self.w as i32, bottom: self.h as i32 }]);

            self.list.SetPipelineState(&self.pso);
            self.list.SetGraphicsRootSignature(&self.rs);
            let heaps: [Option<ID3D12DescriptorHeap>; 1] = [Some(self.srv_heap.clone())];
            self.list.SetDescriptorHeaps(&heaps);
            self.list.SetGraphicsRootDescriptorTable(0, self.srv_heap.GetGPUDescriptorHandleForHeapStart());
            // 常量写进上传缓冲（UPLOAD 堆一直 Map 着，一帧 48 字节开销可忽略），
            // 再用 root CBV 指过去。别改回 SetGraphicsRoot32BitConstants。
            {
                let mut p = std::ptr::null_mut();
                self.cb.res.Map(0, None, Some(&mut p)).map_err(hr("Map(cb)"))?;
                std::ptr::copy_nonoverlapping(
                    consts.as_ptr() as *const u8,
                    p as *mut u8,
                    std::mem::size_of_val(&consts),
                );
                self.cb.res.Unmap(0, None);
            }
            self.list.SetGraphicsRootConstantBufferView(1, self.cb.va);
            // 主图缓冲平时挂在 NON_PIXEL_SHADER_RESOURCE（compute 侧采样态）。pixel shader
            // 采样要求 PIXEL_SHADER_RESOURCE，状态不符时采样结果是未定义的（实测整块纯黑）。
            // 这里在 draw 前临时切过去，画完立刻还回 NON_PIXEL，编辑链下次照旧接手。
            let main_res = self.main.as_ref().map(|m| m.res.clone());
            if let Some(mr) = main_res.as_ref() {
                transition(
                    &self.list,
                    mr,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                );
            }
            self.list.DrawInstanced(3, 1, 0, 0);
            if let Some(mr) = main_res.as_ref() {
                transition(
                    &self.list,
                    mr,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                );
            }

            transition(&self.list, &back, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT);
            self.list.Close().map_err(hr("Close(present)"))?;
            self.submit()?;
            let done = self.shared.signal_cross(&self.queue)?;
            self.shared.set_display_done(done);
            // 编辑窗动画由 WM_PAINT 驱动，跟 vsync 绑死会让图比面板慢一拍。
            let pr = self.swap.Present(0, DXGI_PRESENT(0));
            if pr.is_err() {
                eprintln!("[present] hr={pr:?}");
            }
        }
        Ok(())
    }

    fn wait(&self) -> Result<(), String> {
        unsafe {
            let v = self.fence_val.fetch_add(1, Ordering::SeqCst) + 1;
            self.queue.Signal(&self.fence, v).map_err(hr("Signal"))?;
            self.fence.SetEventOnCompletion(v, self.event.0).map_err(hr("SetEventOnCompletion"))?;
            let r = WaitForSingleObject(self.event.0, 60_000);
            if r != WAIT_OBJECT_0 {
                return Err(format!("fence wait timeout {r:?}"));
            }
        }
        Ok(())
    }

    fn submit(&self) -> Result<(), String> {
        unsafe {
            let list: ID3D12CommandList = self.list.cast().map_err(hr("cast"))?;
            self.queue.ExecuteCommandLists(&[Some(list)]);
        }
        self.wait()?;
        // 同 dx12.rs：fence 正常推进也可能发生在设备被移除之后（draw 命令非法时
        // device 被摘掉、队列照常"完成"），这里每次提交后查一次，把失败锁在真凶上。
        unsafe {
            if let Err(e) = self.device.GetDeviceRemovedReason() {
                return Err(format!("device removed: {e}"));
            }
        }
        Ok(())
    }
}

fn transition(list: &ID3D12GraphicsCommandList, res: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) {
    unsafe {
        let mut b: D3D12_RESOURCE_BARRIER = zeroed();
        b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        b.Anonymous.Transition = ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
            pResource: ManuallyDrop::new(Some(res.clone())),
            Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
            StateBefore: before,
            StateAfter: after,
        });
        list.ResourceBarrier(&[b]);
    }
}

fn slice_blob(b: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) }
}

fn build_pso(
    device: &ID3D12Device,
    rs: &ID3D12RootSignature,
    vs: &ID3DBlob,
    ps: &ID3DBlob,
) -> Result<ID3D12PipelineState, String> {
    unsafe {
        let mut blend: D3D12_BLEND_DESC = zeroed();
        blend.RenderTarget[0].BlendEnable = false.into();
        blend.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
        let mut desc: D3D12_GRAPHICS_PIPELINE_STATE_DESC = zeroed();
        // SampleMask 默认 0xFFFFFFFF（全采样使能）；zeroed() 会给 0，等于把光栅化
        // 输出全 mask 掉——表现就是 Clear（固定功能，不采样）能看到、DrawInstanced
        // 的着色器输出全部消失。必须显式设回全 1。
        desc.SampleMask = u32::MAX;
        desc.pRootSignature = ManuallyDrop::new(Some(rs.clone()));
        desc.VS = D3D12_SHADER_BYTECODE { pShaderBytecode: vs.GetBufferPointer(), BytecodeLength: vs.GetBufferSize() };
        desc.PS = D3D12_SHADER_BYTECODE { pShaderBytecode: ps.GetBufferPointer(), BytecodeLength: ps.GetBufferSize() };
        desc.BlendState = blend;
        desc.RasterizerState = D3D12_RASTERIZER_DESC {
            FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_NONE,
            FrontCounterClockwise: false.into(), DepthClipEnable: true.into(), ..Default::default()
        };
        desc.DepthStencilState = D3D12_DEPTH_STENCIL_DESC { DepthEnable: false.into(), ..Default::default() };
        desc.InputLayout = D3D12_INPUT_LAYOUT_DESC { pInputElementDescs: std::ptr::null(), NumElements: 0 };
        desc.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
        desc.NumRenderTargets = 1;
        desc.RTVFormats[0] = DXGI_FORMAT_B8G8R8A8_UNORM;
        desc.SampleDesc = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
        let pso: ID3D12PipelineState = device
            .CreateGraphicsPipelineState(&desc)
            .map_err(hr("CreateGraphicsPipelineState"))?;
        Ok(pso)
    }
}
