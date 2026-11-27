//! Direct3D 11 character-grid renderer.
//!
//! One R8 glyph atlas (16x8 cells, ASCII 0..127) rasterised once with GDI, one R8_UINT
//! grid texture (one byte per cell = ASCII code), and one fullscreen triangle whose pixel
//! shader maps pixel -> cell -> glyph -> atlas texel. No vertex/index/constant buffers.

use std::ffi::c_void;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::Fxc::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::core::*;

const SHADER: &str = r#"
Texture2D<uint>  grid  : register(t0);
Texture2D<float> atlas : register(t1);

float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 t = float2((id << 1) & 2, id & 2);
    return float4(t * float2(2, -2) + float2(-1, 1), 0, 1);
}

float4 ps(float4 pos : SV_Position) : SV_Target {
    uint2 p = uint2(pos.xy);
    uint2 c = p / CELL;
    uint g = grid.Load(int3(c, 0));
    float a = atlas.Load(int3(uint2(g % 16, g / 16) * CELL + p - c * CELL, 0));
    return lerp(BG, FG, a);
}
"#;

/// Shared GPU state: device, shaders and glyph atlas. One per process.
pub struct Gpu {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    factory: IDXGIFactory2,
    atlas: Option<ID3D11ShaderResourceView>,
    /// Cell size in pixels.
    pub cell: (u32, u32),
}

/// One window's swapchain and character grid.
pub struct View {
    swapchain: IDXGISwapChain1,
    rtv: Option<ID3D11RenderTargetView>,
    grid: ID3D11Texture2D,
    grid_srv: Option<ID3D11ShaderResourceView>,
    width: u32,
    height: u32,
    /// Grid size in cells (covers the whole window).
    pub cols: u32,
    pub rows: u32,
}

impl Gpu {
    pub fn new(font_px: i32, fg: [f32; 3], bg: [f32; 3]) -> Result<Self> {
        unsafe {
            let mut device = None;
            let mut ctx = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                // Single-threaded and no driver worker threads: we issue one draw per second.
                D3D11_CREATE_DEVICE_BGRA_SUPPORT
                    | D3D11_CREATE_DEVICE_SINGLETHREADED
                    | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )?;
            let device: ID3D11Device = device.unwrap();
            let ctx: ID3D11DeviceContext = ctx.unwrap();
            let factory: IDXGIFactory2 = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;

            // Glyph atlas.
            let (cw, ch, pixels) = rasterise_atlas(font_px);
            let atlas_desc = D3D11_TEXTURE2D_DESC {
                Width: cw * 16,
                Height: ch * 8,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: pixels.as_ptr() as *const c_void,
                SysMemPitch: cw * 16,
                SysMemSlicePitch: 0,
            };
            let mut atlas_tex = None;
            device.CreateTexture2D(&atlas_desc, Some(&init), Some(&mut atlas_tex))?;
            let mut atlas = None;
            device.CreateShaderResourceView(&atlas_tex.unwrap(), None, Some(&mut atlas))?;

            // Shaders (constants baked into the source, so no constant buffer).
            let src = format!(
                "static const uint2 CELL = uint2({cw}, {ch});\n\
                 static const float4 FG = float4({}, {}, {}, 1);\n\
                 static const float4 BG = float4({}, {}, {}, 1);\n{SHADER}",
                fg[0], fg[1], fg[2], bg[0], bg[1], bg[2]
            );
            let vs_code = compile(&src, s!("vs"), s!("vs_4_0"))?;
            let ps_code = compile(&src, s!("ps"), s!("ps_4_0"))?;
            let mut vs = None;
            let mut ps = None;
            device.CreateVertexShader(blob_bytes(&vs_code), None, Some(&mut vs))?;
            device.CreatePixelShader(blob_bytes(&ps_code), None, Some(&mut ps))?;
            ctx.VSSetShader(vs.as_ref(), None);
            ctx.PSSetShader(ps.as_ref(), None);
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);

            Ok(Gpu { device, ctx, factory, atlas, cell: (cw, ch) })
        }
    }
}

impl View {
    pub fn new(gpu: &Gpu, hwnd: HWND, width: u32, height: u32) -> Result<Self> {
        unsafe {
            let mut desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                ..Default::default()
            };
            let swapchain = match gpu.factory.CreateSwapChainForHwnd(&gpu.device, hwnd, &desc, None, None) {
                Ok(s) => s,
                Err(e) => {
                    // Flip model can be refused for some child windows; fall back to blt model.
                    crate::log!("flip swapchain failed ({e}), falling back to DISCARD");
                    desc.BufferCount = 1;
                    desc.SwapEffect = DXGI_SWAP_EFFECT_DISCARD;
                    gpu.factory.CreateSwapChainForHwnd(&gpu.device, hwnd, &desc, None, None)?
                }
            };
            let _ = gpu.factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER | DXGI_MWA_NO_WINDOW_CHANGES);

            let back: ID3D11Texture2D = swapchain.GetBuffer(0)?;
            let mut rtv = None;
            gpu.device.CreateRenderTargetView(&back, None, Some(&mut rtv))?;

            let (cols, rows) = (width.div_ceil(gpu.cell.0), height.div_ceil(gpu.cell.1));
            let grid_desc = D3D11_TEXTURE2D_DESC {
                Width: cols,
                Height: rows,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8_UINT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let mut grid = None;
            gpu.device.CreateTexture2D(&grid_desc, None, Some(&mut grid))?;
            let grid = grid.unwrap();
            let mut grid_srv = None;
            gpu.device.CreateShaderResourceView(&grid, None, Some(&mut grid_srv))?;

            Ok(View { swapchain, rtv, grid, grid_srv, width, height, cols, rows })
        }
    }

    /// Upload the grid (`cells.len() == cols * rows`, one ASCII byte per cell), draw, Present.
    /// Errors (e.g. device removed) are returned to the caller.
    pub fn draw(&self, gpu: &Gpu, cells: &[u8]) -> Result<()> {
        unsafe {
            let ctx = &gpu.ctx;
            ctx.UpdateSubresource(&self.grid, 0, None, cells.as_ptr() as *const c_void, self.cols, 0);
            ctx.PSSetShaderResources(0, Some(&[self.grid_srv.clone(), gpu.atlas.clone()]));
            // Flip-model Present unbinds the render target, so bind it every frame.
            ctx.OMSetRenderTargets(Some(std::slice::from_ref(&self.rtv)), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: self.width as f32,
                Height: self.height as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            ctx.Draw(3, 0);
            self.swapchain.Present(1, DXGI_PRESENT(0)).ok()
        }
    }
}

fn compile(src: &str, entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    unsafe {
        let mut code = None;
        let mut errors = None;
        let r = D3DCompile(
            src.as_ptr() as *const c_void,
            src.len(),
            None,
            None,
            None,
            entry,
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        );
        if let Some(e) = errors {
            crate::log!("shader: {}", String::from_utf8_lossy(blob_bytes(&e)));
        }
        r.map(|_| code.unwrap())
    }
}

fn blob_bytes(b: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) }
}

/// Rasterise printable ASCII (32..126) of a monospace system font into a 16x8-cell,
/// one-byte-per-pixel coverage bitmap. Returns (cell_w, cell_h, pixels).
///
/// GDI is used because it is always present, needs no extra crate or embedded font data,
/// and gives grayscale-antialiased glyphs at any DPI-scaled size in ~30 lines.
fn rasterise_atlas(font_px: i32) -> (u32, u32, Vec<u8>) {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let font = CreateFontW(
            -font_px, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0,
            DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY,
            (FIXED_PITCH.0 | FF_MODERN.0) as u32, w!("Consolas"),
        );
        let old_font = SelectObject(dc, font.into());
        let mut tm = TEXTMETRICW::default();
        let _ = GetTextMetricsW(dc, &mut tm);
        let (cw, ch) = (tm.tmAveCharWidth as u32, tm.tmHeight as u32);
        let (w, h) = (cw * 16, ch * 8);

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
        let old_bmp = SelectObject(dc, bmp.into());
        SetTextColor(dc, COLORREF(0x00FF_FFFF));
        SetBkMode(dc, TRANSPARENT);
        for c in 32u16..127 {
            let (x, y) = ((c % 16) as u32 * cw, (c / 16) as u32 * ch);
            let _ = TextOutW(dc, x as i32, y as i32, &[c]);
        }
        let _ = GdiFlush();
        let bgra = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
        let pixels = bgra.as_chunks::<4>().0.iter().map(|p| p[1]).collect();

        SelectObject(dc, old_bmp);
        SelectObject(dc, old_font);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(dc);
        (cw, ch, pixels)
    }
}
