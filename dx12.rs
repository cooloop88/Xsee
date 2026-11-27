//! dx12.rs —— 原生 D3D12 compute 薄底座（取代 wgpu，零第三方 GPU 依赖）。
//!
//! 只服务 gpu.rs 的 RLD 锐化：16 个 compute kernel、交错 f32 buffer 进出。
//! 纪律（gpu-raw-调研.md 第二节，去掉 wgpu 那层后依旧成立）：
//! - 枚举硬件适配器，拒软件 WARP/llvmpipe（CPU 管线更快）。
//! - FXC：d3dcompiler_47.dll（系统自带）运行时编译 CS_5_1，不碰 PATH 上的 dxcompiler.dll。
//! - root signature 用 root UAV（免 descriptor heap）+ 36×u32 root constants（b0）；
//!   LA 布局 11 个 UAV、LC 布局 6 个，均在 root 参数上限内。
//! - 每 pass 之间插 UAV barrier（同 buffer 先写后读必须有序）；
//!   整段一个 command list 一次 submit，fence 等待读回。
//! - 任何失败返回 Err，调用方 fail-fast（无 CPU 兜底）。

use std::ffi::c_void;
use std::mem::{ManuallyDrop, zeroed};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1, IDXGIFactory1,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Interface, PCSTR};

/// HANDLE 是裸 *mut c_void，windows-rs 不标 Send/Sync；fence event 只用于
/// WaitForSingleObject，多线程按 run_lock 串行访问，包一层显式声明。
struct Event(HANDLE);
unsafe impl Send for Event {}
unsafe impl Sync for Event {}

/// 全局共享 device：多个 GPU 模块（gpu_session / gpu_pipe）共用同一个
/// D3D12 device + queue，使它们之间能通过 GPU VA 直接接力（跨模块零拷贝）。
/// 用一把锁串行化 submit/fence，避免并发 Signal 同一 auto-reset event 的竞态。
pub struct Shared {
    pub dev: Arc<Device>,
    pub submit_lock: Mutex<()>,
    /// 跨队列围栏：编辑链（compute queue）与显示链（direct queue）共用。
    /// 两边不共用队列，必须靠这把 fence 互相等，才能把同一份显存结果直接接力。
    pub cross_fence: ID3D12Fence,
    cross_val: AtomicU64,
    /// 显示链读完主图缓冲后写这里；编辑链下次写同一缓冲前 GPU 侧等它。
    display_done: AtomicU64,
}
/// 全局共享设备格子。**可变**（`Mutex<Option<..>>`）而不是 `OnceLock<Option<..>>`：
/// 编辑窗关闭时要把设备连同管线一起放掉，否则关窗后驱动侧几十上百兆一直挂着
/// （实测与图片像素量无关，属固定开销）。下次进编辑窗 `shared()` 会重新建。
static SHARED: OnceLock<Mutex<Option<Arc<Shared>>>> = OnceLock::new();

fn shared_cell() -> &'static Mutex<Option<Arc<Shared>>> {
    SHARED.get_or_init(|| Mutex::new(None))
}

/// 长任务忙计数（整幅上传、整条编辑链、几何重排）。
/// 贴屏那条路（paint）**不许**排在一条几百毫秒的链后面：它是同步提交 + 等 fence，
/// 排进去就是整个窗口卡住。paint 先看这个计数，忙就贴上一帧缓存，把 GPU 让出去。
static BUSY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// 诊断开关：`XSEE_DBG_DISPATCH=1` 时把每次 dispatch 的组数打到 stderr。
fn dbg_disp() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("XSEE_DBG_DISPATCH").map(|v| v == "1").unwrap_or(false))
}

pub struct BusyGuard;
impl BusyGuard {
    pub fn enter() -> Self {
        BUSY.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}
impl Drop for BusyGuard {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}
/// 有长任务在跑（贴屏要让路）。
pub fn busy() -> bool {
    BUSY.load(std::sync::atomic::Ordering::SeqCst) > 0
}

/// 取全局共享 device（懒建）。失败（无硬件卡）返回 None。
/// 每次调用一把互斥锁（无争用，纳秒级），换来「关编辑窗能把设备放掉」。
pub fn shared() -> Option<Arc<Shared>> {
    let mut cell = shared_cell().lock().unwrap();
    if let Some(s) = cell.as_ref() {
        return Some(s.clone());
    }
    let built = match Device::new() {
        Ok(dev) => {
            let cross_fence = unsafe {
                match dev.device.CreateFence(0, D3D12_FENCE_FLAGS(0)) {
                    Ok(f) => f,
                    Err(e) => { eprintln!("dx12 shared cross fence: {e}"); return None; }
                }
            };
            Some(Arc::new(Shared {
                dev: Arc::new(dev),
                submit_lock: Mutex::new(()),
                cross_fence,
                cross_val: AtomicU64::new(0),
                display_done: AtomicU64::new(0),
            }))
        }
        Err(e) => { eprintln!("dx12 shared device init: {e}"); None }
    };
    *cell = built.clone();
    built
}

/// 放掉全局共享设备（编辑窗关闭时调）。仍被别处 `Arc` 引用时会延后到最后一个
/// 引用消失才真正销毁；下一次 `shared()` 重新建设备。
pub fn release_shared() {
    if let Some(cell) = SHARED.get() {
        *cell.lock().unwrap() = None;
    }
}

impl Shared {
    /// 在当前队列排一个 signal，返回本次 fence 值。GPU 侧等这个值的队列必须
    /// 是另一条队列；同队列用 Device 自带 fence 即可。
    pub fn signal_cross(&self, queue: &ID3D12CommandQueue) -> Result<u64, String> {
        unsafe {
            let v = self.cross_val.fetch_add(1, Ordering::SeqCst) + 1;
            queue.Signal(&self.cross_fence, v).map_err(hr_ok("cross Signal"))?;
            Ok(v)
        }
    }

    /// 在当前队列排一个 wait（GPU 侧，非 CPU 阻塞）。value=0 视作已完成。
    pub fn wait_cross(&self, queue: &ID3D12CommandQueue, value: u64) -> Result<(), String> {
        if value == 0 { return Ok(()); }
        unsafe {
            queue.Wait(&self.cross_fence, value).map_err(hr_ok("cross Wait"))?;
        }
        Ok(())
    }

    pub fn display_done(&self) -> u64 {
        self.display_done.load(Ordering::SeqCst)
    }

    pub fn set_display_done(&self, v: u64) {
        self.display_done.store(v, Ordering::SeqCst);
    }
}

pub struct Device {
    pub device: ID3D12Device,
    pub queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    event: Event,
    fence_val: std::sync::atomic::AtomicU64,
}

/// 资源：默认堆上的 UAV buffer（可 COPY_DST / COPY_SRC）。
#[derive(Clone)]
pub struct Buf {
    pub res: ID3D12Resource,
    pub va: u64,
    pub size: u64,
}

/// root signature + 一组 PSO（每个 kernel 一个）。
pub struct Pipelines {
    pub rs: ID3D12RootSignature,
    pub psos: Vec<ID3D12PipelineState>,
}

fn hr_ok(label: &str) -> impl Fn(windows::core::Error) -> String + '_ {
    move |e| format!("{label}: {e}")
}

impl Device {
    /// 建设备 + 队列 + fence。失败（无硬件卡/驱动旧）返回 Err。
    pub fn new() -> Result<Self, String> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(hr_ok("CreateDXGIFactory1"))?;
            let mut device_opt: Option<ID3D12Device> = None;
            let mut chosen: Option<IDXGIAdapter1> = None;
            for i in 0..16u32 {
                let Ok(adapter) = factory.EnumAdapters1(i) else { break };
                let Ok(desc) = adapter.GetDesc1() else { continue };
                if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                    continue;
                }
                // 先只认支持 D3D11 的卡（D3D12CreateDevice 要的最低档）
                if D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device_opt).is_ok()
                    && device_opt.is_some()
                {
                    chosen = Some(adapter);
                    break;
                }
                device_opt = None;
            }
            // 没硬件卡就直接失败，不回落 WARP（CPU 管线更快，回落只会更慢）
            let _ = chosen;
            let device = device_opt.ok_or("no hardware D3D12 adapter")?;

            let qd = D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_COMPUTE,
                Priority: 0,
                Flags: D3D12_COMMAND_QUEUE_FLAGS(0),
                NodeMask: 0,
            };
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&qd)
                .map_err(hr_ok("CreateCommandQueue"))?;
            let fence: ID3D12Fence = device
                .CreateFence(0, D3D12_FENCE_FLAGS(0))
                .map_err(hr_ok("CreateFence"))?;
            let event = Event(CreateEventW(None, false, false, None).map_err(hr_ok("CreateEventW"))?);
            Ok(Self { device, queue, fence, event, fence_val: std::sync::atomic::AtomicU64::new(0) })
        }
    }

    /// 编译 HLSL 的一批 entry 为 PSO。
    pub fn compile_pipelines(
        &self,
        hlsl: &str,
        name: &str,
        entries: &[&str],
        uav_count: u32,
    ) -> Result<Pipelines, String> {
        unsafe {
            let rs = self.build_root_sig(uav_count)?;
            let mut psos = Vec::with_capacity(entries.len());
            for entry in entries {
                let blob = compile_cs(hlsl, name, entry)?;
                let bc = D3D12_SHADER_BYTECODE {
                    pShaderBytecode: blob.GetBufferPointer(),
                    BytecodeLength: blob.GetBufferSize(),
                };
                let mut desc: D3D12_COMPUTE_PIPELINE_STATE_DESC = unsafe { zeroed() };
                desc.pRootSignature = ManuallyDrop::new(Some(rs.clone()));
                desc.CS = bc;
                // ManuallyDrop 避免 desc 析构时 Release 我们还要复用的 rs
                let pso: ID3D12PipelineState = self
                    .device
                    .CreateComputePipelineState(std::mem::transmute::<_, &D3D12_COMPUTE_PIPELINE_STATE_DESC>(&desc))
                    .map_err(hr_ok("CreateComputePipelineState"))?;
                psos.push(pso);
            }
            Ok(Pipelines { rs, psos })
        }
    }

    pub(crate) unsafe fn build_root_sig(&self, uav_count: u32) -> Result<ID3D12RootSignature, String> {
        // param 0: 36 个 32-bit root constants → b0
        // param 1..: root UAV → u0,u1,...
        let mut params: Vec<D3D12_ROOT_PARAMETER> = Vec::with_capacity(1 + uav_count as usize);
        let mut c: D3D12_ROOT_PARAMETER = unsafe { zeroed() };
        c.ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        c.Anonymous.Constants = D3D12_ROOT_CONSTANTS {
            ShaderRegister: 0,
            RegisterSpace: 0,
            Num32BitValues: 36,
        };
        c.ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
        params.push(c);
        for u in 0..uav_count {
            let mut p: D3D12_ROOT_PARAMETER = unsafe { zeroed() };
            p.ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
            p.Anonymous.Descriptor = D3D12_ROOT_DESCRIPTOR {
                ShaderRegister: u,
                RegisterSpace: 0,
            };
            p.ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
            params.push(p);
        }
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 0,
            pStaticSamplers: std::ptr::null(),
            Flags: D3D12_ROOT_SIGNATURE_FLAGS(0),
        };
        let mut blob: Option<ID3DBlob> = None;
        let mut err: Option<ID3DBlob> = None;
        D3D12SerializeRootSignature(
            &desc,
            D3D_ROOT_SIGNATURE_VERSION_1,
            &mut blob,
            Some(&mut err),
        )
        .map_err(hr_ok("D3D12SerializeRootSignature"))?;
        let blob = blob.ok_or("serialize root sig: null blob")?;
        let rs: ID3D12RootSignature = self
            .device
            .CreateRootSignature(0, slice_blob(&blob))
            .map_err(hr_ok("CreateRootSignature"))?;
        Ok(rs)
    }

    /// 默认堆 buffer（UAV + COPY）。size 需 4 对齐但这里都按字节给。
    pub fn buffer(&self, size: u64) -> Result<Buf, String> {
        unsafe {
            let hp = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            };
            let rd = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Alignment: 0,
                Width: size.max(4),
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_UNKNOWN,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            };
            let mut res: Option<ID3D12Resource> = None;
            self.device
                .CreateCommittedResource(
                    &hp,
                    D3D12_HEAP_FLAG_NONE,
                    &rd,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    None,
                    &mut res,
                )
                .map_err(hr_ok("CreateCommittedResource(default)"))?;
            let res = res.ok_or("default buffer: null")?;
            let va = res.GetGPUVirtualAddress();
            Ok(Buf { res, va, size })
        }
    }

    /// upload 堆（CPU 写 → GPU 读，COPY_SRC），用于写 uni/coefs/rgb。
    pub fn upload(&self, size: u64) -> Result<Buf, String> {
        unsafe {
            let hp = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_UPLOAD,
                ..Default::default()
            };
            let rd = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Alignment: 0,
                Width: size.max(64),
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_UNKNOWN,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: D3D12_RESOURCE_FLAG_NONE,
            };
            let mut res: Option<ID3D12Resource> = None;
            self.device
                .CreateCommittedResource(
                    &hp,
                    D3D12_HEAP_FLAG_NONE,
                    &rd,
                    D3D12_RESOURCE_STATE_GENERIC_READ,
                    None,
                    &mut res,
                )
                .map_err(hr_ok("CreateCommittedResource(upload)"))?;
            let res = res.ok_or("upload buffer: null")?;
            let va = res.GetGPUVirtualAddress();
            Ok(Buf { res, va, size })
        }
    }

    /// readback 堆（GPU 写 → CPU 读，COPY_DST）。
    pub fn readback(&self, size: u64) -> Result<Buf, String> {
        unsafe {
            let hp = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_READBACK,
                ..Default::default()
            };
            let rd = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Alignment: 0,
                Width: size.max(4),
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_UNKNOWN,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: D3D12_RESOURCE_FLAG_NONE,
            };
            let mut res: Option<ID3D12Resource> = None;
            self.device
                .CreateCommittedResource(
                    &hp,
                    D3D12_HEAP_FLAG_NONE,
                    &rd,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut res,
                )
                .map_err(hr_ok("CreateCommittedResource(readback)"))?;
            let res = res.ok_or("readback buffer: null")?;
            Ok(Buf { res, va: 0, size })
        }
    }

    /// CPU 读 readback buffer 的开头一段（fence 等完之后调）。
    pub fn read_map<F: FnOnce(&[u8])>(b: &Buf, len: usize, f: F) -> Result<(), String> {
        Self::read_map_at(b, 0, len, f)
    }

    /// CPU 读 readback buffer 的任意一段（分块读回：一块一块取，不整幅进内存）。
    pub fn read_map_at<F: FnOnce(&[u8])>(b: &Buf, off: usize, len: usize, f: F) -> Result<(), String> {
        unsafe {
            let mut ptr: *mut c_void = std::ptr::null_mut();
            b.res
                .Map(0, None, Some(&mut ptr))
                .map_err(hr_ok("Map(readback)"))?;
            let base = ptr as *const u8;
            let slice = std::slice::from_raw_parts(base.add(off), len);
            f(slice);
            b.res.Unmap(0, None);
        }
        Ok(())
    }

    /// CPU 写 upload buffer 的开头一段。
    pub fn write_upload(&self, b: &Buf, data: &[u8]) -> Result<(), String> {
        unsafe {
            let mut ptr: *mut c_void = std::ptr::null_mut();
            b.res
                .Map(0, None, Some(&mut ptr))
                .map_err(hr_ok("Map(upload)"))?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
            b.res.Unmap(0, None);
        }
        Ok(())
    }
}

/// 录制一次 compute 图并提交 + fence 等待。
/// `ops` 的每项：(pso 索引, &[UAV VA], &[u32 root constants 36], (gx,gy,gz))
pub struct Cmd<'a> {
    dev: &'a Device,
    alloc: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
}

pub struct Dispatch<'a> {
    pub pso: usize,
    pub uavs: &'a [u64],
    pub uni: &'a [u32; 36],
    pub groups: (u32, u32, u32),
}

impl<'a> Cmd<'a> {
    pub fn new(dev: &'a Device, pl: &Pipelines) -> Result<Self, String> {
        unsafe {
            let alloc: ID3D12CommandAllocator = dev
                .device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COMPUTE)
                .map_err(hr_ok("CreateCommandAllocator"))?;
            let list: ID3D12GraphicsCommandList = dev
                .device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COMPUTE, &alloc, None)
                .map_err(hr_ok("CreateCommandList"))?;
            list.SetComputeRootSignature(&pl.rs);
            Ok(Self { dev, alloc, list })
        }
    }

    /// 录一条 dispatch（写 root constants + root UAV + barrier + Dispatch）。
    /// 每个 kernel 之后都插全局 UAV barrier，保证「先写后读」顺序（同 wgpu pass 间的隐式屏障）。
    pub fn dispatch(&self, pl: &Pipelines, d: &Dispatch<'_>) -> Result<(), &'static str> {
        unsafe {
            // LA(11 root UAV) 与 LC(6 root UAV) 是两套 root signature，
            // 同一条 list 里两组 PSO 交替用，每次 dispatch 都重设对应的 rs。
            self.list.SetComputeRootSignature(&pl.rs);
            self.list.SetPipelineState(&pl.psos[d.pso]);
            self.list.SetComputeRoot32BitConstants(
                0,
                36,
                d.uni.as_ptr() as *const c_void,
                0,
            );
            for (i, va) in d.uavs.iter().enumerate() {
                self.list.SetComputeRootUnorderedAccessView((i + 1) as u32, *va);
            }
            // Dispatch 每个维度最多 65535 个线程组。逐像素 kernel 的 groups 是
            // (ceil(n/256), 1, 1)，大图会溢出（22MP → 87310 组），D3D12 判非法参数、
            // Close 报 E_INVALIDARG，整条 GPU 编辑链静默失败并回退 CPU。
            // 这里把一维折成二维发，shader 侧用 PX_ID 把 y 折回线性下标。
            let (mut gx, mut gy, gz) = d.groups;
            if gz == 1 && gy == 1 && gx > 65535 {
                gy = gx.div_ceil(65535);
                gx = 65535;
            }
            if dbg_disp() {
                eprintln!(
                    "dispatch pso={} n={} groups={}x{}x{} uavs={}",
                    d.pso, d.uni[0], gx, gy, gz, d.uavs.len()
                );
            }
            self.list.Dispatch(gx, gy, gz);
            // 全局 UAV barrier：pResource = null 表示所有 UAV 都等这次 dispatch 写完。
            let mut bar: D3D12_RESOURCE_BARRIER = zeroed();
            bar.Type = D3D12_RESOURCE_BARRIER_TYPE_UAV;
            bar.Anonymous.UAV = ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                pResource: ManuallyDrop::new(None),
            });
            self.list.ResourceBarrier(&[bar]);
        }
        Ok(())
    }

    /// 资源状态转换显式接口：跨模块把结果缓冲交给显示链采样时要用。
    pub fn transition(&self, res: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) {
        unsafe {
            let mut b: D3D12_RESOURCE_BARRIER = zeroed();
            b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
            b.Anonymous.Transition = ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: ManuallyDrop::new(Some(res.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            });
            self.list.ResourceBarrier(&[b]);
        }
    }

    /// upload → default 的拷贝（写输入数据），录进同一条 list。
    /// default buffer 建时为 UAV 态，拷入前后做 UAV↔COPY_DEST 转换。
    pub fn copy_upload(&self, dst: &Buf, src: &Buf, bytes: u64) {
        self.copy_upload_at(dst, 0, src, 0, bytes);
    }

    /// 任意偏移的 upload → default 拷贝（分块上传走这一支）。
    pub fn copy_upload_at(&self, dst: &Buf, dst_off: u64, src: &Buf, src_off: u64, bytes: u64) {
        if bytes == 0 {
            return;
        }
        unsafe {
            self.transition(&dst.res, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_DEST);
            self.list.CopyBufferRegion(&dst.res, dst_off, &src.res, src_off, bytes);
            self.transition(&dst.res, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        }
    }

    /// 任意偏移的 default → default 拷贝（显存内搬运：裁剪、整幅复制）。
    /// 两端都在 UAV 态，拷入前后各自转一次 COPY_DEST / COPY_SOURCE。
    pub fn copy_region(&self, dst: &Buf, dst_off: u64, src: &Buf, src_off: u64, bytes: u64) {
        if bytes == 0 {
            return;
        }
        unsafe {
            self.transition(&src.res, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
            self.transition(&dst.res, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_DEST);
            self.list.CopyBufferRegion(&dst.res, dst_off, &src.res, src_off, bytes);
            self.transition(&dst.res, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
            self.transition(&src.res, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        }
    }

    /// 结果缓冲已从 UAV 交给显示链采样（ALL_SHADER_RESOURCE）后的读回：
    /// 保存时只走这一趟，读回前 SRV→COPY_SOURCE，读完立刻回到 SRV。
    pub fn copy_srv_to_readback(&self, dst: &Buf, src: &Buf, bytes: u64) {
        if bytes == 0 { return; }
        unsafe {
            self.transition(&src.res, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_SOURCE);
            self.list.CopyBufferRegion(&dst.res, 0, &src.res, 0, bytes);
            self.transition(&src.res, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        }
    }

    /// default → readback 拷贝（UAV→COPY_SOURCE→UAV）。
    pub fn copy_to_readback(&self, dst: &Buf, src: &Buf, bytes: u64) {
        self.copy_to_readback_at(dst, 0, src, 0, bytes);
    }

    /// 任意偏移的 default → readback 拷贝。分块读回（只读视口那一块）走这一支。
    pub fn copy_to_readback_at(&self, dst: &Buf, dst_off: u64, src: &Buf, src_off: u64, bytes: u64) {
        if bytes == 0 {
            return;
        }
        unsafe {
            self.transition(&src.res, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
            self.list.CopyBufferRegion(&dst.res, dst_off, &src.res, src_off, bytes);
            self.transition(&src.res, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        }
    }

    /// 提交、等待完成。**全局串行**：device 只有一条 queue + 一个 fence，
    /// 两个线程各自 Signal/Wait 同一 auto-reset event 会互相抢唤醒（一个等到、
    /// 另一个超时）。所有提交都过这把锁。
    pub fn submit(&mut self) -> Result<(), String> {
        let shared = crate::dx12::shared();
        let _g = shared
            .as_ref()
            .map(|s| s.submit_lock.lock().unwrap_or_else(|e| e.into_inner()));
        self.submit_locked()
    }

    /// 提交时不取 `submit_lock`（调用方已持有）。分块上传/读回一次拿锁干完一批，
    /// 免得每块都抢一次锁被别的线程穿插成几十段。
    pub fn submit_locked(&mut self) -> Result<(), String> {
        unsafe {
            self.list.Close().map_err(hr_ok("Close"))?;
            let cmd: ID3D12CommandList = self.list.cast().map_err(hr_ok("cast cmdlist"))?;
            self.dev.queue.ExecuteCommandLists(&[Some(cmd)]);
            let v = self.dev.fence_val.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            self.dev
                .queue
                .Signal(&self.dev.fence, v)
                .map_err(hr_ok("Signal"))?;
            self.dev
                .fence
                .SetEventOnCompletion(v, self.dev.event.0)
                .map_err(hr_ok("SetEventOnCompletion"))?;
            let r = WaitForSingleObject(self.dev.event.0, 60_000);
            if r != WAIT_OBJECT_0 {
                return Err(format!("fence wait timeout ({r:?})"));
            }
            // fence 正常 signal 也可能发生在设备被移除之后：GPU 挂了之后
            // 队列里剩下的命令照样"完成"，fence 照样推进，于是错误被吞掉，
            // 下一次 CreateCommandAllocator 才冒出 0x887A0005，定位全乱。
            // 这里每次提交后查一次，把失败锁在真正出问题的那一条命令上。
            if let Err(e) = self.dev.device.GetDeviceRemovedReason() {
                return Err(format!("device removed: {e}"));
            }
        }
        Ok(())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.event.0);
        }
    }
}

fn slice_blob(b: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) }
}

fn compile_cs(hlsl: &str, name: &str, entry: &str) -> Result<ID3DBlob, String> {
    unsafe {
        let mut code: Option<ID3DBlob> = None;
        let mut err: Option<ID3DBlob> = None;
        let c_name = std::ffi::CString::new(name).unwrap_or_default();
        let c_entry = std::ffi::CString::new(entry).unwrap_or_default();
        let c_target = std::ffi::CString::new("cs_5_1").unwrap_or_default();
        let r = D3DCompile(
            hlsl.as_ptr() as *const c_void,
            hlsl.len(),
            PCSTR(c_name.as_ptr() as *const u8),
            None,
            None,
            PCSTR(c_entry.as_ptr() as *const u8),
            PCSTR(c_target.as_ptr() as *const u8),
            // 不给优化 flag（=D3DCOMPILE_OPTIMIZATION_LEVEL1 默认）：
            // O3 会做 FMA 收缩/倒数近似，RL 20 轮迭代把这点差异放大成 0.46% 的
            // 早停翻转离群；默认级别与 CPU C++ 的 f32 路径一致（历史 wgpu 版同口径）。
            0,
            0,
            &mut code,
            Some(&mut err),
        );
        // FXC 的 warning 与 error 共用 error blob：只有 HRESULT 失败才是真错误。
        // 直接把非空 blob 当失败会把 X4000 这类无害警告误判成 device 初始化失败。
        if let Err(e) = r {
            let msg = err
                .as_ref()
                .map(|b| String::from_utf8_lossy(slice_blob(b)).to_string())
                .unwrap_or_default();
            return Err(format!("FXC {name}::{entry}: {e} {msg}"));
        }
        code.ok_or_else(|| format!("FXC {name}::{entry}: null blob"))
    }
}
