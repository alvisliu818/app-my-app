//! 托盘图标：运行时用像素画出来（不依赖 exe 内嵌资源）。
//!
//! 形状：圆角方块底（蓝色渐变）+ 左边一整块、右边上下两块的白色分区，
//! 每块顶上都有一条浅蓝标题栏 —— 一眼能看出是「窗口分区 / 布局」。

use std::ffi::c_void;

use crate::ffi::*;

const SS: i32 = 4; // 每个最终像素做 4×4 超采样，边缘就有 16 级抗锯齿

#[derive(Clone, Copy)]
struct Col {
    r: f64,
    g: f64,
    b: f64,
    a: f64,
}

impl Col {
    const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r: r as f64 / 255.0, g: g as f64 / 255.0, b: b as f64 / 255.0, a: 1.0 }
    }
    const fn rgba(r: u8, g: u8, b: u8, a: f64) -> Self {
        Self { r: r as f64 / 255.0, g: g as f64 / 255.0, b: b as f64 / 255.0, a }
    }
}

const BG_TOP: Col = Col::rgb(0x4C, 0x92, 0xF8);
const BG_BOTTOM: Col = Col::rgb(0x12, 0x3A, 0xA8);
const PANE: Col = Col::rgb(0xF5, 0xF9, 0xFF);
const BAR: Col = Col::rgb(0x2E, 0x79, 0xE8);

/// 底、左块、右上块、右下块（归一化坐标 x0,y0,x1,y1）
const BG: [f64; 4] = [0.0, 0.0, 1.0, 1.0];
const PANES: [[f64; 4]; 3] = [
    [0.130, 0.245, 0.472, 0.750],
    [0.532, 0.245, 0.868, 0.462],
    [0.532, 0.533, 0.868, 0.750],
];
const BG_R: f64 = 0.205;
const PANE_R: f64 = 0.062;
const BAR_H: f64 = 0.072;

/// 归一化坐标下，点是否落在圆角矩形里
fn in_round_rect(x: f64, y: f64, rc: [f64; 4], r: f64) -> bool {
    let [x0, y0, x1, y1] = rc;
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let hw = (x1 - x0) * 0.5;
    let hh = (y1 - y0) * 0.5;
    let qx = (x - cx).abs() - (hw - r).max(0.0);
    let qy = (y - cy).abs() - (hh - r).max(0.0);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r <= 0.0
}

/// src over dst
fn over(dst: &mut Col, src: Col, cov: f64) {
    let sa = src.a * cov;
    if sa <= 0.0 {
        return;
    }
    let da = dst.a;
    let oa = sa + da * (1.0 - sa);
    if oa <= 1e-6 {
        *dst = Col { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
        return;
    }
    dst.r = (src.r * sa + dst.r * da * (1.0 - sa)) / oa;
    dst.g = (src.g * sa + dst.g * da * (1.0 - sa)) / oa;
    dst.b = (src.b * sa + dst.b * da * (1.0 - sa)) / oa;
    dst.a = oa;
}

/// 画一张 size×size 的图标，返回自上而下的 BGRA 像素
pub fn render_bgra(size: i32) -> Vec<u8> {
    let n = size.max(8);
    let canvas = n * SS;
    let mut buf = vec![Col { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }; (canvas * canvas) as usize];

    for py in 0..canvas {
        for px in 0..canvas {
            let x = (px as f64 + 0.5) / canvas as f64;
            let y = (py as f64 + 0.5) / canvas as f64;
            let mut c = Col { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };

            if in_round_rect(x, y, BG, BG_R) {
                // 竖向渐变 + 顶部一点高光，像一块「屏幕」
                let t = y.clamp(0.0, 1.0);
                c = Col {
                    r: BG_TOP.r + (BG_BOTTOM.r - BG_TOP.r) * t,
                    g: BG_TOP.g + (BG_BOTTOM.g - BG_TOP.g) * t,
                    b: BG_TOP.b + (BG_BOTTOM.b - BG_TOP.b) * t,
                    a: 1.0,
                };
                let hl = (1.0 - (y / 0.55).min(1.0)) * 0.14;
                over(&mut c, Col::rgba(255, 255, 255, hl), 1.0);

                for pane in PANES.iter() {
                    if !in_round_rect(x, y, *pane, PANE_R) {
                        continue;
                    }
                    over(&mut c, PANE, 1.0);
                    // 标题栏：贴在该块顶部
                    let bar = [pane[0], pane[1], pane[2], pane[1] + BAR_H];
                    if in_round_rect(x, y, bar, PANE_R * 0.7) {
                        over(&mut c, BAR, 1.0);
                    }
                }
            }

            buf[(py * canvas + px) as usize] = c;
        }
    }

    // 4×4 盒式降采样（按 alpha 加权，避免深色描边发灰）
    let mut out = vec![0u8; (n * n * 4) as usize];
    let cnt = (SS * SS) as f64;
    for y in 0..n {
        for x in 0..n {
            let (mut sr, mut sg, mut sb, mut sa) = (0.0, 0.0, 0.0, 0.0);
            for sy in 0..SS {
                for sx in 0..SS {
                    let c = buf[(((y * SS + sy) * canvas) + (x * SS + sx)) as usize];
                    sr += c.r * c.a;
                    sg += c.g * c.a;
                    sb += c.b * c.a;
                    sa += c.a;
                }
            }
            let a = sa / cnt;
            let (r, g, b) = if sa > 1e-6 {
                (sr / sa, sg / sa, sb / sa)
            } else {
                (0.0, 0.0, 0.0)
            };
            let i = ((y * n + x) * 4) as usize;
            out[i] = (b * 255.0).round().clamp(0.0, 255.0) as u8;
            out[i + 1] = (g * 255.0).round().clamp(0.0, 255.0) as u8;
            out[i + 2] = (r * 255.0).round().clamp(0.0, 255.0) as u8;
            out[i + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// 按托盘实际需要的小图标尺寸创建 HICON（失败返回 0，调用方回退到系统默认图标）
pub fn create() -> HICON {
    // SM_CXSMICON = 49：100% 缩放是 16，150% 是 24
    let size = unsafe { GetSystemMetrics(49) }.clamp(16, 64);
    let bgra = render_bgra(size);
    unsafe {
        let mut bi: BITMAPINFO = Default::default();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = size;
        bi.bmiHeader.biHeight = -size; // 负高度 = 自上而下
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = 0; // BI_RGB
        let mut bits: *mut c_void = std::ptr::null_mut();
        let hbm = CreateDIBSection(0, &bi, 0 /* DIB_RGB_COLORS */, &mut bits, 0, 0);
        if hbm == 0 || bits.is_null() {
            return 0;
        }
        std::ptr::copy_nonoverlapping(bgra.as_ptr() as *const c_void, bits, bgra.len());
        let mask = CreateBitmap(size, size, 1, 1, std::ptr::null());
        let ii = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: hbm };
        let icon = CreateIconIndirect(&ii);
        DeleteObject(hbm);
        if mask != 0 {
            DeleteObject(mask);
        }
        icon
    }
}

#[cfg(test)]
mod tests {
    use super::render_bgra;

    /// 开发用：设了 WINLAYOUT_ICON_PREVIEW=<path.bmp> 时把画好的图标写成 BMP，
    /// 方便直接看效果（32 位 BI_RGB，自上而下像素转成 BMP 的自下而上行序）。
    #[test]
    fn dump_preview_bmp() {
        let path = match std::env::var("WINLAYOUT_ICON_PREVIEW") {
            Ok(p) if !p.trim().is_empty() => p,
            _ => return,
        };
        for size in [16i32, 24, 32, 64, 128] {
            let px = render_bgra(size);
            let mut out = Vec::new();
            let data_len = (size * size * 4) as u32;
            out.extend_from_slice(b"BM");
            out.extend_from_slice(&(14 + 40 + data_len).to_le_bytes());
            out.extend_from_slice(&[0u8; 4]);
            out.extend_from_slice(&(14 + 40u32).to_le_bytes());
            out.extend_from_slice(&40u32.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes()); // 高度为正 = 自下而上
            out.extend_from_slice(&1u16.to_le_bytes());
            out.extend_from_slice(&32u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
            out.extend_from_slice(&data_len.to_le_bytes());
            for _ in 0..4 {
                out.extend_from_slice(&0u32.to_le_bytes()); // dpi / 调色板
            }
            for y in (0..size).rev() {
                let row = (y * size * 4) as usize;
                out.extend_from_slice(&px[row..row + (size * 4) as usize]);
            }
            let dir = std::path::PathBuf::from(&path);
            if let Some(p) = dir.parent() {
                if let Err(e) = std::fs::create_dir_all(p) {
                    eprintln!("建目录失败 {:?}: {}", p, e);
                }
                eprintln!("目录 {:?} 存在={}", p, p.exists());
            }
            let file = dir.join(format!("winlayout-icon-{}.bmp", size));
            match std::fs::write(&file, out) {
                Ok(_) => eprintln!("已写出 {:?}", file),
                Err(e) => eprintln!("写 {:?} 失败: {}", file, e),
            }
        }
    }

    #[test]
    fn icon_pixels_are_sane() {
        let px = render_bgra(32);
        assert_eq!(px.len(), 32 * 32 * 4);
        // 中心偏上应该是不透明的亮色分区
        let i = ((10 * 32 + 12) * 4) as usize;
        assert_eq!(px[i + 3], 255);
        // 四角是圆角外侧，必须完全透明
        assert_eq!(px[3], 0);
    }
}
