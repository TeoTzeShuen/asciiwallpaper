//! Direct3D 11 character-grid renderer.
//!
//! One R8 glyph atlas (16x8 slots, ASCII 0..127) rasterised once with GDI at the full font
//! size, with mipmaps, and per view three small RGBA8 grid textures: scene foreground (RGB colour
//! with the ASCII glyph packed into alpha), scene background, and the text layer (same RGBA+glyph
//! packing). One fullscreen triangle whose pixel shader maps pixel -> cell -> glyph -> atlas.
//! Glyph scaling draws the full-size atlas into smaller cells: the mip level matching the scale
//! gives clean, evenly weighted small glyphs. Atlas slots are padded to powers of two so mip
//! levels don't blend neighbouring glyphs. The background is sampled bilinearly, so per-cell
//! background colours blend into smooth gradients.
//! No vertex/index/constant buffers.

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
Texture2D<float4> fgtex : register(t0);
Texture2D<float>  atlas : register(t1);
Texture2D<float4> bgtex : register(t2);
Texture2D<float4> tfg   : register(t3);
SamplerState      lin   : register(s0);

// Coverage of glyph `g` at pixel `p` in a grid of `cell`-sized cells: the position inside the
// cell (0..1) maps onto the glyph's full-size area in its atlas slot, read at mip level `lod`.
float glyph(uint g, uint2 p, uint2 cell, float lod) {
    float2 f = (float2(p % cell) + 0.5) / float2(cell);
    float2 uv = (float2(g % 16, g / 16) * SLOT + f * GLYPH) / (SLOT * float2(16, 8));
    return atlas.SampleLevel(lin, uv, lod);
}

float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 t = float2((id << 1) & 2, id & 2);
    return float4(t * float2(2, -2) + float2(-1, 1), 0, 1);
}

float4 ps(float4 pos : SV_Position) : SV_Target {
    uint2 p = uint2(pos.xy);
    uint2 c = p / CELL;
    uint w, h;
    fgtex.GetDimensions(w, h);
    float3 col = bgtex.SampleLevel(lin, pos.xy / float2(uint2(w, h) * CELL), 0).rgb;
    float4 cell = fgtex.Load(int3(c, 0));
    uint g = uint(cell.a * 255.0 + 0.5);
    if (g > 32) {
        col = lerp(col, cell.rgb, glyph(g, p, CELL, LOD));
    }

    // Text layer on top, in its own cell size; blank cells leave the scene untouched.
    uint2 tc = p / TCELL;
    float4 tcell = tfg.Load(int3(tc, 0));
    uint tg = uint(tcell.a * 255.0 + 0.5);
    if (tg > 32) {
        col = lerp(col, tcell.rgb, glyph(tg, p, TCELL, TLOD));
    }
    return float4(col, 1);
}
"#;

pub type Rgb = [u8; 3];

/// CPU-side grid: text colour + glyph (`[r, g, b, ch]`) and background colour for every cell.
pub struct Cells {
    pub cols: u32,
    pub rows: u32,
    /// `[r, g, b, glyph]`: ASCII byte packed in the unused alpha channel.
    pub fg: Vec<[u8; 4]>,
    pub bg: Vec<[u8; 4]>,
    /// Set whenever `bg` changes; the background texture is only uploaded when it is set.
    pub bg_dirty: bool,
    /// Who last filled `bg` (0 = nobody in particular). A scene with a static background can
    /// skip recomputing it while the tag still matches.
    pub bg_tag: u64,
}

impl Cells {
    pub fn new(cols: u32, rows: u32) -> Self {
        let n = (cols * rows) as usize;
        Cells { cols, rows, fg: vec![[0, 0, 0, b' ']; n], bg: vec![[0; 4]; n], bg_dirty: true, bg_tag: 0 }
    }

    /// Grid for the text layer: no unused background buffer.
    pub fn new_text(cols: u32, rows: u32) -> Self {
        let n = (cols * rows) as usize;
        Cells { cols, rows, fg: vec![[0, 0, 0, b' ']; n], bg: Vec::new(), bg_dirty: false, bg_tag: 0 }
    }

    pub fn fill(&mut self, ch: u8, fg: Rgb, bg: Rgb) {
        self.fg.fill(cell(fg, ch));
        // Tag matches Photo::draw's solid-background tag, so unchanged backgrounds skip upload.
        let tag = 2 << 32 | u64::from(bg[0]) << 16 | u64::from(bg[1]) << 8 | u64::from(bg[2]);
        if self.bg_tag != tag {
            self.bg.fill(rgba(bg));
            self.bg_tag = tag;
            self.bg_dirty = true;
        }
    }

    /// Clear all cells to blank spaces without touching the background.
    pub fn clear_fg(&mut self) {
        self.fg.fill([0, 0, 0, b' ']);
    }

    /// Set one cell's glyph and text colour; out-of-range positions are ignored.
    pub fn put(&mut self, x: i32, y: i32, ch: u8, fg: Rgb) {
        if (0..self.cols as i32).contains(&x) && (0..self.rows as i32).contains(&y) {
            let i = (y as u32 * self.cols + x as u32) as usize;
            self.fg[i] = cell(fg, ch);
        }
    }
}

pub fn cell([r, g, b]: Rgb, ch: u8) -> [u8; 4] {
    [r, g, b, ch]
}

pub fn rgba([r, g, b]: Rgb) -> [u8; 4] {
    [r, g, b, 255]
}

/// Shared GPU state: device, shaders and glyph atlas. One per process.
pub struct Gpu {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    factory: IDXGIFactory2,
    atlas: Option<ID3D11ShaderResourceView>,
    /// Scene cell size on screen in pixels (the full-size glyph times the glyph scale).
    pub cell: (u32, u32),
    /// Text-layer cell size (the full-size glyph times the text scale).
    pub text_cell: (u32, u32),
}

/// One window's swapchain and character grid.
pub struct View {
    swapchain: IDXGISwapChain1,
    back: ID3D11Texture2D,
    rtv: Option<ID3D11RenderTargetView>,
    /// Scene foreground (RGB+glyph), scene background, and text-layer foreground (RGB+glyph) textures.
    tex: [(ID3D11Texture2D, Option<ID3D11ShaderResourceView>); 3],
    width: u32,
    height: u32,
    /// Scene grid size in cells (covers the whole window).
    pub cols: u32,
    pub rows: u32,
    /// Text-layer grid size in cells.
    pub text_cols: u32,
    pub text_rows: u32,
}

impl Gpu {
    /// `font_px` is the full-size font height; `scale` and `text_scale` (0..=1) shrink the scene
    /// and text-layer cells. Cells are at least one pixel wide, so scales below one
    /// glyph-width-pixel behave like that minimum.
    pub fn new(font_px: i32, scale: f32, text_scale: f32) -> Result<Self> {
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

            // Glyph atlas at full size, with a full mip chain generated on the GPU.
            let (gw, gh, (sw, sh), pixels) = rasterise_atlas(font_px);
            let atlas_desc = D3D11_TEXTURE2D_DESC {
                Width: sw * 16,
                Height: sh * 8,
                MipLevels: 0, // full chain
                ArraySize: 1,
                Format: DXGI_FORMAT_R8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
                ..Default::default()
            };
            let mut atlas_tex = None;
            device.CreateTexture2D(&atlas_desc, None, Some(&mut atlas_tex))?;
            let atlas_tex = atlas_tex.unwrap();
            ctx.UpdateSubresource(&atlas_tex, 0, None, pixels.as_ptr() as *const c_void, sw * 16, 0);
            let mut atlas = None;
            device.CreateShaderResourceView(&atlas_tex, None, Some(&mut atlas))?;
            ctx.GenerateMips(atlas.as_ref().unwrap());

            // Screen cells: the glyph shrunk by the scale, keeping its shape, never under 1 px wide;
            // plus the mip level that matches that size.
            let cell_for = |scale: f32| {
                let scale = scale.clamp(1.0 / gw as f32, 1.0);
                let cell = (((gw as f32 * scale).round() as u32).max(1), ((gh as f32 * scale).round() as u32).max(1));
                (cell, (gw as f32 / cell.0 as f32).log2().max(0.0))
            };
            let ((cw, ch), lod) = cell_for(scale);
            let ((tw, th), tlod) = cell_for(text_scale);

            // Shaders (constants baked into the source, so no constant buffer).
            let src = format!(
                "static const uint2 CELL = uint2({cw}, {ch});\n\
                 static const uint2 TCELL = uint2({tw}, {th});\n\
                 static const float TLOD = {tlod:.4};\n\
                 static const float2 GLYPH = float2({gw}, {gh});\n\
                 static const float2 SLOT = float2({sw}, {sh});\n\
                 static const float LOD = {lod:.4};\n{SHADER}"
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

            let sampler_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device.CreateSamplerState(&sampler_desc, Some(&mut sampler))?;
            ctx.PSSetSamplers(0, Some(&[sampler]));

            Ok(Gpu { device, ctx, factory, atlas, cell: (cw, ch), text_cell: (tw, th) })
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
            let (text_cols, text_rows) = (width.div_ceil(gpu.text_cell.0), height.div_ceil(gpu.text_cell.1));
            let tex = [
                grid_texture(gpu, cols, rows, DXGI_FORMAT_R8G8B8A8_UNORM)?,
                grid_texture(gpu, cols, rows, DXGI_FORMAT_R8G8B8A8_UNORM)?,
                grid_texture(gpu, text_cols, text_rows, DXGI_FORMAT_R8G8B8A8_UNORM)?,
            ];

            Ok(View { swapchain, back, rtv, tex, width, height, cols, rows, text_cols, text_rows })
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Upload the scene grid (`cols` x `rows`) and, when `text_dirty` is set, the text layer
    /// (`text_cols` x `text_rows`; only its foreground/glyph texture is used), and draw into the
    /// back buffer without presenting yet.
    pub fn render(&self, gpu: &Gpu, cells: &mut Cells, text: &Cells, text_dirty: bool) {
        unsafe {
            let ctx = &gpu.ctx;
            let [(fg, fg_srv), (bg, bg_srv), (tfg, tfg_srv)] = &self.tex;
            if text_dirty {
                ctx.UpdateSubresource(tfg, 0, None, text.fg.as_ptr() as *const c_void, self.text_cols * 4, 0);
            }
            ctx.UpdateSubresource(fg, 0, None, cells.fg.as_ptr() as *const c_void, self.cols * 4, 0);
            if cells.bg_dirty {
                ctx.UpdateSubresource(bg, 0, None, cells.bg.as_ptr() as *const c_void, self.cols * 4, 0);
                cells.bg_dirty = false;
            }
            ctx.PSSetShaderResources(
                0,
                Some(&[fg_srv.clone(), gpu.atlas.clone(), bg_srv.clone(), tfg_srv.clone()]),
            );
            // Flip-model Present unbinds the render target, so bind it every frame.
            ctx.OMSetRenderTargets(Some(std::slice::from_ref(&self.rtv)), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: self.width as f32,
                Height: self.height as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            ctx.Draw(3, 0);
        }
    }

    /// Copy an identical-size mirror screen's rendered back buffer before presenting either view.
    pub fn copy_from(&self, gpu: &Gpu, src: &View) {
        unsafe {
            gpu.ctx.CopyResource(&self.back, &src.back);
        }
    }

    /// Present the back buffer. Errors (e.g. device removed) are returned to the caller.
    pub fn present(&self) -> Result<()> {
        unsafe { self.swapchain.Present(1, DXGI_PRESENT(0)).ok() }
    }
}

/// A `cols` x `rows` texture the CPU rewrites every frame, plus its shader view.
fn grid_texture(gpu: &Gpu, cols: u32, rows: u32, format: DXGI_FORMAT) -> Result<(ID3D11Texture2D, Option<ID3D11ShaderResourceView>)> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: cols,
        Height: rows,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        ..Default::default()
    };
    unsafe {
        let mut tex = None;
        gpu.device.CreateTexture2D(&desc, None, Some(&mut tex))?;
        let tex = tex.unwrap();
        let mut srv = None;
        gpu.device.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
        Ok((tex, srv))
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

/// Rasterise printable ASCII (32..126) of a monospace system font into a 16x8-slot,
/// one-byte-per-pixel coverage bitmap. Each glyph sits at the top-left of a slot padded to
/// power-of-two dimensions. Returns (glyph_w, glyph_h, (slot_w, slot_h), pixels).
///
/// GDI is used because it is always present, needs no extra crate or embedded font data,
/// and gives grayscale-antialiased glyphs at any DPI-scaled size in ~30 lines.
fn rasterise_atlas(font_px: i32) -> (u32, u32, (u32, u32), Vec<u8>) {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let font = CreateFontW(
            -font_px.max(1), 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0,
            DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY,
            (FIXED_PITCH.0 | FF_MODERN.0) as u32, w!("Consolas"),
        );
        let old_font = SelectObject(dc, font.into());
        let mut tm = TEXTMETRICW::default();
        let _ = GetTextMetricsW(dc, &mut tm);
        // Tiny fonts can report a zero width; a cell is never smaller than one pixel.
        let (cw, ch) = ((tm.tmAveCharWidth as u32).max(1), (tm.tmHeight as u32).max(1));
        let (sw, sh) = (cw.next_power_of_two(), ch.next_power_of_two());
        let (w, h) = (sw * 16, sh * 8);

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
            let (x, y) = ((c % 16) as u32 * sw, (c / 16) as u32 * sh);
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
        (cw, ch, (sw, sh), pixels)
    }
}
