//! Видеокарта: устройство Direct3D 11, Direct2D поверх него и цепочка кадров окна — как в shenlou.
//!
//! Путь как в примере Microsoft «Devices and device contexts»: `D3D11CreateDevice` →
//! `ID2D1Device` → `ID2D1DeviceContext`; цепочка — `CreateSwapChainForHwnd` с двумя буферами
//! и `DXGI_SWAP_EFFECT_FLIP_DISCARD`, задний буфер — цель рисования через
//! `CreateBitmapFromDxgiSurface`. Видеокарта не дала устройство — тот же путь на WARP.

use std::mem::ManuallyDrop;

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, ID2D1Bitmap1,
    ID2D1DeviceContext, ID2D1Factory1, ID2D1Image, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_MWA_NO_ALT_ENTER, DXGI_PRESENT,
    DXGI_SCALING, DXGI_SCALING_NONE, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
    IDXGIAdapter, IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
};
use windows::core::Interface;

use super::super::log;

/// Буферов в цепочке кадров: один на экране, в другой рисуем.
const BUFFERS: u32 = 2;

/// Всё, что живёт на видеокарте и пропадает вместе с устройством.
pub(super) struct Gpu {
    device: ID3D11Device,
    pub context: ID2D1DeviceContext,
    pub brush: ID2D1SolidColorBrush,
    chain: IDXGISwapChain1,
    /// Задний буфер как цель рисования; `None` только на время смены размера буферов.
    target: Option<ID2D1Bitmap1>,
}

/// Устройство пропало: видеокарту сбросили, обновили драйвер или вынули.
#[derive(Debug)]
pub(super) struct DeviceLost(pub String);

impl Gpu {
    /// Видеокарта для окна; не дала устройство — WARP.
    pub fn for_window(
        d2d: &ID2D1Factory1,
        window: HWND,
        size: (u32, u32),
        scale: f32,
    ) -> Result<Self> {
        match Self::create(d2d, D3D_DRIVER_TYPE_HARDWARE, window, size, scale) {
            Ok(gpu) => Ok(gpu),
            Err(error) => {
                log::error(
                    "The video card gave no device, drawing in software (WARP)",
                    format!("{error:#}"),
                );
                Self::create(d2d, D3D_DRIVER_TYPE_WARP, window, size, scale)
                    .context("could not create a device even on WARP")
            }
        }
    }

    fn create(
        d2d: &ID2D1Factory1,
        driver: D3D_DRIVER_TYPE,
        window: HWND,
        size: (u32, u32),
        scale: f32,
    ) -> Result<Self> {
        let mut device = None;
        // SAFETY: указатель — на локальную переменную; уровни возможностей — по умолчанию.
        unsafe {
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
        }
        .context("D3D11CreateDevice gave no device")?;
        let device = device.context("D3D11CreateDevice returned an empty device")?;
        let dxgi: IDXGIDevice = device
            .cast()
            .context("the Direct3D device has no DXGI interface")?;

        // SAFETY: фабрика и устройство живы; контекст создаётся без особых настроек.
        let context = unsafe {
            let d2d_device = d2d
                .CreateDevice(&dxgi)
                .context("Direct2D did not accept the device")?;
            d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .context("could not create the drawing context")?
        };
        // SAFETY: контекст только что создан и принадлежит этой функции.
        unsafe {
            // Единица рисования — пункт при масштабе 100 %.
            context.SetDpi(96.0 * scale, 96.0 * scale);
            // Серое сглаживание текста, как у shenlou: под слоем прозрачности ClearType невозможен.
            context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        }

        let chain = swap_chain(&device, &dxgi, window, size)?;
        let target = back_buffer(&context, &chain, scale)?;
        // SAFETY: цвет — локальное значение.
        let brush = unsafe { context.CreateSolidColorBrush(&WHITE, None) }
            .context("could not create the brush")?;
        Ok(Self {
            device,
            context,
            brush,
            chain,
            target: Some(target),
        })
    }

    /// Цель рисования кадра — задний буфер окна.
    pub fn target(&self) -> Option<&ID2D1Bitmap1> {
        self.target.as_ref()
    }

    /// Новый масштаб окна: буферы цепочки другого размера.
    pub fn resize(&mut self, size: (u32, u32), scale: f32) -> Result<()> {
        // SAFETY: контекст принадлежит этой структуре.
        unsafe { self.context.SetDpi(96.0 * scale, 96.0 * scale) };
        // Пока на задний буфер есть ссылки, ResizeBuffers откажет.
        // SAFETY: контекст сейчас не рисует — размер меняется между кадрами.
        unsafe { self.context.SetTarget(None::<&ID2D1Image>) };
        self.target = None;
        // SAFETY: ссылок на буферы больше нет; 0 и UNKNOWN — оставить число и формат.
        unsafe {
            self.chain.ResizeBuffers(
                0,
                size.0,
                size.1,
                DXGI_FORMAT_UNKNOWN,
                DXGI_SWAP_CHAIN_FLAG(0),
            )
        }
        .with_context(|| format!("could not resize the frame to {}×{}", size.0, size.1))?;
        self.target = Some(back_buffer(&self.context, &self.chain, scale)?);
        Ok(())
    }

    /// Показывает нарисованный кадр с ближайшим кадром экрана.
    pub fn present(&self) -> std::result::Result<(), PresentError> {
        // SAFETY: цепочка жива; кадр уже нарисован (EndDraw прошёл).
        let result = unsafe { self.chain.Present(1, DXGI_PRESENT(0)) };
        if result == DXGI_ERROR_DEVICE_REMOVED || result == DXGI_ERROR_DEVICE_RESET {
            return Err(PresentError::Lost(self.lost_reason(result)));
        }
        // DXGI_STATUS_OCCLUDED и прочие успешные коды — окно просто не видно.
        result.ok().map_err(PresentError::Other)
    }

    /// Почему пропало устройство — для журнала.
    pub fn lost_reason(&self, code: windows::core::HRESULT) -> DeviceLost {
        // SAFETY: устройство живо; вызов только читает причину.
        let reason = unsafe { self.device.GetDeviceRemovedReason() };
        DeviceLost(match reason {
            Ok(()) => format!("{code}"),
            Err(reason) => format!("{code}, reason: {reason}"),
        })
    }
}

/// Неудача показа кадра.
#[derive(Debug)]
pub(super) enum PresentError {
    Lost(DeviceLost),
    Other(windows::core::Error),
}

/// Цепочка кадров окна без растяжения (`DXGI_SCALING_NONE`): пока окно меняет масштаб, прежний
/// кадр стоит на месте, а не плывёт. Не дала такую цепочка — берётся растягивающая.
fn swap_chain(
    device: &ID3D11Device,
    dxgi: &IDXGIDevice,
    window: HWND,
    size: (u32, u32),
) -> Result<IDXGISwapChain1> {
    swap_chain_scaled(device, dxgi, window, size, DXGI_SCALING_NONE).or_else(|error| {
        log::error(
            "A non-stretching swap chain was not created, using a stretching one",
            format!("{error:#}"),
        );
        swap_chain_scaled(device, dxgi, window, size, DXGI_SCALING_STRETCH)
    })
}

fn swap_chain_scaled(
    device: &ID3D11Device,
    dxgi: &IDXGIDevice,
    window: HWND,
    size: (u32, u32),
    scaling: DXGI_SCALING,
) -> Result<IDXGISwapChain1> {
    let description = DXGI_SWAP_CHAIN_DESC1 {
        Width: size.0,
        Height: size.1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: BUFFERS,
        Scaling: scaling,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        // Окно непрозрачное.
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        ..Default::default()
    };
    // SAFETY: устройство живо; описание — локальное значение; окно принадлежит потоку.
    unsafe {
        let adapter = dxgi
            .GetAdapter()
            .context("the device has no video adapter")?;
        let factory: IDXGIFactory2 = adapter
            .GetParent()
            .context("the video adapter has no DXGI 1.2 factory")?;
        let chain = factory
            .CreateSwapChainForHwnd(device, window, &description, None, None)
            .context("could not create the window swap chain")?;
        // Alt+Enter не должен уводить полоску в полноэкранный режим. Не вышло — не беда:
        // полноэкранного режима окно всё равно не просит, а фокуса не берёт.
        let _ = factory.MakeWindowAssociation(window, DXGI_MWA_NO_ALT_ENTER);
        Ok(chain)
    }
}

fn back_buffer(
    context: &ID2D1DeviceContext,
    chain: &IDXGISwapChain1,
    scale: f32,
) -> Result<ID2D1Bitmap1> {
    let properties = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_IGNORE,
        },
        dpiX: 96.0 * scale,
        dpiY: 96.0 * scale,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        colorContext: ManuallyDrop::new(None),
    };
    // SAFETY: цепочка жива; свойства — локальное значение.
    unsafe {
        let surface: IDXGISurface = chain
            .GetBuffer(0)
            .context("the swap chain gave no back buffer")?;
        context
            .CreateBitmapFromDxgiSurface(&surface, Some(&properties))
            .context("Direct2D did not accept the back buffer as a target")
    }
}

const WHITE: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 1.0,
};
