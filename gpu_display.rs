//! gpu_display.rs —— GPU 显示管线：把 BGRA 图像画到 HWND 的 DX12 swap chain。
//!
//! 用全屏三角形 + 硬件线性采样（gpu_display.hlsl）替代 GDI 的 StretchDIBits。
//! 缩放/平移只改 UV；图像上传一次驻留显存，之后每帧只画一个三角形。
//! 初始化失败一律返回 Err（无 CPU 兜底，见 GPU 迁移方案 P0）。
//!
//! 这是 P1 显示管线底座：先提供可独立验证的显示能力，随后把画布切过来。

use std::mem::{ManuallyDrop, zeroed};
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Foundation::{HANDLE, HWND, RECT, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_11_0, ID3DBlob};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_PRESENT, DXGI_SCALING_NONE,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIFactory1, IDXGIFactory2, IDXGISwapChain1, IDXGISwapChain3,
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
    srv: D3D12_CPU_DESCRIPTOR_HANDLE,
}

/// 一条显示管线，绑定一个 HWND。
pub struct Display {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    swap: IDXGISwapChain3,
    fence: ID3D12Fence,
    event: Event,
    fence_val: AtomicU64,
    rtv_heap: ID3D12DescriptorHeap,
    srv_heap: ID3D12DescriptorHeap,
    rs: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    alloc: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    img: Option<ImgTex>,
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
            let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(hr("CreateDXGIFactory1"))?;
            let mut device_opt: Option<ID3D12Device> = None;
            for i in 0..16u32 {
                let Ok(adapter) = factory.EnumAdapters1(i) else { break };
                let Ok(desc) = adapter.GetDesc1() else { continue };
                if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                    continue;
                }
                if D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device_opt).is_ok()
                    && device_opt.is_some()
                {
                    break;
                }
                device_opt = None;
            }
            let device = device_opt.ok_or("no hardware D3D12 adapter")?;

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
            let mut scd: DXGI_SWAP_CHAIN_DESC1 = zeroed();
            scd.Width = w;
            scd.Height = h;
            scd.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
            scd.SampleDesc = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
            scd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
            scd.BufferCount = RTV_COUNT;
            scd.Scaling = DXGI_SCALING_NONE;
            scd.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
            scd.AlphaMode = DXGI_ALPHA_MODE_IGNORE;
            let swap1: IDXGISwapChain1 = factory2
                .CreateSwapChainForHwnd(&queue, hwnd, &scd, None, None)
                .map_err(hr("CreateSwapChainForHwnd"))?;
            let swap: IDXGISwapChain3 = swap1.cast().map_err(hr("swap3 cast"))?;

            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAGS(0)).map_err(hr("CreateFence"))?;
            let event = Event(CreateEventW(None, false, false, None).map_err(hr("CreateEventW"))?);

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
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(hr("CreateDescriptorHeap(SRV)"))?;

            // root signature：t0 SRV（descriptor table）+ 静态线性采样器（s0）
            let ranges = [D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                NumDescriptors: 1,
                BaseShaderRegister: 0,
                RegisterSpace: 0,
                OffsetInDescriptorsFromTableStart: 0,
            }];
            let mut params: [D3D12_ROOT_PARAMETER; 1] = zeroed();
            params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
            params[0].Anonymous.DescriptorTable = D3D12_ROOT_DESCRIPTOR_TABLE {
                NumDescriptorRanges: 1,
                pDescriptorRanges: ranges.as_ptr(),
            };
            params[0].ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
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
                NumParameters: 1,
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
                device, queue, swap, fence, event, fence_val: AtomicU64::new(0),
                rtv_heap, srv_heap, rs, pso, alloc, list, img: None, rtv_size, w, h,
            };
            d.build_rtvs()?;
            Ok(d)
        }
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

    /// 上传一张 BGRA8 图像到 GPU 纹理（w*h*4 字节），常驻显存。
    pub fn set_image(&mut self, bgra: &[u8], w: u32, h: u32) -> Result<(), String> {
        if w == 0 || h == 0 || bgra.len() < (w as usize) * (h as usize) * 4 {
            return Err("set_image: bad args".into());
        }
        unsafe {
            self.wait()?;
            let bytes_per_row = w * 4;
            let row_pitch = (bytes_per_row + 255) & !255;
            let total = (row_pitch * h) as u64;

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
            let mut ptr = std::ptr::null_mut();
            up.Map(0, None, Some(&mut ptr)).map_err(hr("Map(upload)"))?;
            for y in 0..h as usize {
                std::ptr::copy_nonoverlapping(
                    bgra.as_ptr().add(y * bytes_per_row as usize),
                    (ptr as *mut u8).add(y * row_pitch as usize),
                    bytes_per_row as usize,
                );
            }
            up.Unmap(0, None);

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

            self.alloc.Reset().map_err(hr("alloc.Reset"))?;
            self.list.Reset(&self.alloc, None).map_err(hr("list.Reset"))?;
            let src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(up.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            Width: w, Height: h, Depth: 1, RowPitch: row_pitch,
                        },
                    },
                },
            };
            let dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(tex.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            self.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            transition(&self.list, &tex, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
            self.list.Close().map_err(hr("Close(set_image)"))?;
            self.submit()?;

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
            self.img = Some(ImgTex { res: tex, srv });
        }
        Ok(())
    }

    /// 把当前图像画到 swap chain 并 Present。
    pub fn present(&mut self) -> Result<(), String> {
        if self.img.is_none() {
            return Ok(());
        }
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
            self.list.DrawInstanced(3, 1, 0, 0);

            transition(&self.list, &back, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT);
            self.list.Close().map_err(hr("Close(present)"))?;
            self.submit()?;
            self.swap.Present(1, DXGI_PRESENT(0));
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
        self.wait()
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
