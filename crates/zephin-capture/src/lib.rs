//! 单帧屏幕抓取（Windows Graphics Capture 路径）。
//!
//! 旧实现走 xcap 的 GDI `BitBlt(桌面 DC)`：它会强制 DWM 把当前帧回读到系统内存，
//! 硬件加速窗口/视频上会卡住合成器一拍，表现为截图瞬间整屏“卡一下”。
//! 这里改用 Windows.Graphics.Capture（WGC）：由合成器直接拷贝一帧到 GPU 纹理，
//! 再拷到 staging 纹理读回，不会打断桌面呈现；同时尽力关闭黄色捕获边框与光标。
//!
//! 调用方在失败时仍可回退到 xcap/GDI 旧路径（例如 Windows 10 不支持关闭边框）。
//! 进程须已声明 Per-Monitor V2 DPI 感知（两个插件入口都已设置）。

use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use windows::core::Interface;
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat};
use windows::Win32::Foundation::{HMODULE, POINT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

/// 抓取到的显示器画面（RGBA8，按物理像素）。
pub struct CapturedMonitor {
    /// 显示器左上角物理坐标（虚拟桌面坐标系）。
    pub origin: (i32, i32),
    /// 显示器 DPI 缩放（144dpi = 1.5）。
    pub scale: f32,
    pub width: u32,
    pub height: u32,
    /// 行优先 RGBA8888，长度 = width * height * 4。
    pub rgba: Vec<u8>,
}

fn capture_wgc(hmonitor: HMONITOR, width: u32, height: u32) -> Result<Vec<u8>, String> {
    unsafe {
        // 不在这里初始化 COM：覆盖层进程随后要由 winit 调用 OleInitialize(STA) 建窗口，
        // 这里若先 RoInitialize(MTA) 会导致 winit 的 OleInitialize 报 RPC_E_CHANGED_MODE 并 panic。
        // WGC / D3D11 的激活工厂在未显式初始化 COM 的 Win32 线程上也可用（与 xcap 一致）。

        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .map_err(|e| format!("D3D11CreateDevice: {e}"))?;
        let device = device.ok_or_else(|| "D3D11 设备为空".to_string())?;
        let context = context.ok_or_else(|| "D3D11 上下文为空".to_string())?;

        let dxgi_device: IDXGIDevice = device
            .cast()
            .map_err(|e| format!("IDXGIDevice: {e}"))?;
        let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)
            .map_err(|e| format!("CreateDirect3D11DeviceFromDXGIDevice: {e}"))?;
        let rt_device: IDirect3DDevice = inspectable
            .cast()
            .map_err(|e| format!("IDirect3DDevice: {e}"))?;

        let interop: IGraphicsCaptureItemInterop =
            windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                .map_err(|e| format!("IGraphicsCaptureItemInterop: {e}"))?;
        let item: GraphicsCaptureItem = interop
            .CreateForMonitor(hmonitor)
            .map_err(|e| format!("CreateForMonitor: {e}"))?;
        let size = item.Size().map_err(|e| format!("item.Size: {e}"))?;

        let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &rt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            1,
            size,
        )
        .map_err(|e| format!("CreateFreeThreaded: {e}"))?;

        let (tx, rx) = mpsc::channel::<Result<Vec<u8>, String>>();
        let device_for_cb = device.clone();
        let context_for_cb = context.clone();
        let tx_for_cb = tx.clone();
        let handler =
            TypedEventHandler::<Direct3D11CaptureFramePool, windows::core::IInspectable>::new(
                move |pool, _| {
                    let Some(pool) = pool.as_ref() else {
                        return Ok(());
                    };
                    match read_frame(pool, &device_for_cb, &context_for_cb, width, height) {
                        Ok(Some(bytes)) => {
                            let _ = tx_for_cb.send(Ok(bytes));
                        }
                        Ok(None) => {}
                        Err(err) => {
                            let _ = tx_for_cb.send(Err(err));
                        }
                    }
                    Ok(())
                },
            );
        let token = frame_pool
            .FrameArrived(&handler)
            .map_err(|e| format!("FrameArrived: {e}"))?;

        let session = frame_pool
            .CreateCaptureSession(&item)
            .map_err(|e| format!("CreateCaptureSession: {e}"))?;
        // 关闭捕获边框需要在 Win11 上成功；Win10 会失败（此时调用方回退旧路径，
        // 避免出现黄色捕获边框）。光标不录入冻结图，与旧 GDI 路径一致。
        session
            .SetIsBorderRequired(false)
            .map_err(|e| format!("SetIsBorderRequired: {e}"))?;
        let _ = session.SetIsCursorCaptureEnabled(false);
        session
            .StartCapture()
            .map_err(|e| format!("StartCapture: {e}"))?;

        let deadline = Instant::now() + Duration::from_millis(900);
        let result = loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break Err("WGC 等待首帧超时".to_string());
            };
            match rx.recv_timeout(remaining) {
                Ok(res) => break res,
                Err(RecvTimeoutError::Timeout) => break Err("WGC 等待首帧超时".to_string()),
                Err(RecvTimeoutError::Disconnected) => break Err("WGC 帧回调断开".to_string()),
            }
        };

        let _ = frame_pool.RemoveFrameArrived(token);
        let _ = session.Close();
        let _ = frame_pool.Close();
        result
    }
}

fn read_frame(
    pool: &Direct3D11CaptureFramePool,
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    width: u32,
    height: u32,
) -> Result<Option<Vec<u8>>, String> {
    let frame = match pool.TryGetNextFrame() {
        Ok(frame) => frame,
        // 空错误表示当前还没有可用帧，等下一次 FrameArrived
        Err(e) if e.code() == windows::core::Error::empty().code() => return Ok(None),
        Err(e) => return Err(format!("TryGetNextFrame: {e}")),
    };
    let surface = frame.Surface().map_err(|e| format!("Surface: {e}"))?;
    let access: IDirect3DDxgiInterfaceAccess = surface
        .cast()
        .map_err(|e| format!("IDirect3DDxgiInterfaceAccess: {e}"))?;
    let source: ID3D11Texture2D = unsafe { access.GetInterface() }
        .map_err(|e| format!("GetInterface<ID3D11Texture2D>: {e}"))?;

    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { source.GetDesc(&mut desc) };
    if desc.Width < width || desc.Height < height {
        return Err(format!(
            "WGC 帧尺寸过小：{}x{} < {width}x{height}",
            desc.Width, desc.Height
        ));
    }

    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: desc.Format,
        SampleDesc: desc.SampleDesc,
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut staging: Option<ID3D11Texture2D> = None;
    unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }
        .map_err(|e| format!("CreateTexture2D(staging): {e}"))?;
    let staging = staging.ok_or_else(|| "staging 纹理为空".to_string())?;

    let region = D3D11_BOX {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
        front: 0,
        back: 1,
    };
    unsafe {
        context.CopySubresourceRegion(&staging, 0, 0, 0, 0, &source, 0, Some(&region));
    }

    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe { context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
        .map_err(|e| format!("Map: {e}"))?;
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    {
        let src_base = mapped.pData as *const u8;
        let row_pitch = mapped.RowPitch as usize;
        for y in 0..height as usize {
            let src_row = unsafe {
                std::slice::from_raw_parts(src_base.add(y * row_pitch), width as usize * 4)
            };
            let dst_row =
                &mut rgba[y * width as usize * 4..(y + 1) * width as usize * 4];
            for (src, dst) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = 255;
            }
        }
    }
    unsafe { context.Unmap(&staging, 0) };
    let _ = frame.Close();
    let _ = staging;
    let _ = device;
    Ok(Some(rgba))
}

/// 抓取光标所在显示器的一帧画面（物理像素、RGBA）。
pub fn capture_monitor_under_cursor() -> Result<CapturedMonitor, String> {
    unsafe {
        let mut pt = POINT::default();
        GetCursorPos(&mut pt).map_err(|e| format!("GetCursorPos: {e}"))?;
        let hmonitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        if hmonitor.is_invalid() {
            return Err("未找到光标所在显示器".to_string());
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmonitor, &mut info).as_bool() {
            return Err("GetMonitorInfoW 失败".to_string());
        }
        let width = (info.rcMonitor.right - info.rcMonitor.left).max(0) as u32;
        let height = (info.rcMonitor.bottom - info.rcMonitor.top).max(0) as u32;
        if width == 0 || height == 0 {
            return Err("显示器尺寸为空".to_string());
        }
        let mut dpi_x = 0u32;
        let mut dpi_y = 0u32;
        GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y)
            .map_err(|e| format!("GetDpiForMonitor: {e}"))?;
        let scale = if dpi_x > 0 {
            dpi_x as f32 / 96.0
        } else {
            1.0
        };
        let rgba = capture_wgc(hmonitor, width, height)?;
        if rgba.len() != width as usize * height as usize * 4 {
            return Err("WGC 输出尺寸不匹配".to_string());
        }
        Ok(CapturedMonitor {
            origin: (info.rcMonitor.left, info.rcMonitor.top),
            scale,
            width,
            height,
            rgba,
        })
    }
}
