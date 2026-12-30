//! Dynamic 32x32 RGBA system tray badge rendering real-time RAM usage percentage
//! with color-coded pressure levels and crisp 5x7 bitmap typography (zero external deps).

use tauri::image::Image;

const SIZE: usize = 32;

/// Compact 5x7 bitmap glyphs for digits '0'..='9'. Each byte encodes 5 pixels in bits 4..=0.
const DIGITS_5X7: [[u8; 7]; 10] = [
    [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110], // 0
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110], // 1
    [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111], // 2
    [0b01110, 0b10001, 0b00001, 0b00110, 0b00001, 0b10001, 0b01110], // 3
    [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010], // 4
    [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110], // 5
    [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110], // 6
    [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000], // 7
    [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110], // 8
    [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100], // 9
];

/// Renders a 32x32 RGBA tray icon showing the integer RAM load percentage (0..=99).
pub fn render_ram_badge_icon(ram_pct: u8) -> Image<'static> {
    let pct = ram_pct.min(99);
    let (bg_r, bg_g, bg_b) = if pct >= 85 {
        (220u8, 38u8, 38u8) // Crimson red: high memory pressure
    } else if pct >= 70 {
        (217u8, 119u8, 6u8) // Amber: moderate-high pressure
    } else {
        (14u8, 138u8, 198u8) // Ocean blue: healthy
    };

    let mut rgba = vec![0u8; SIZE * SIZE * 4];

    // Draw rounded square badge (radius 6px) with subtle border.
    let cx = (SIZE as f32 - 1.0) / 2.0;
    let cy = (SIZE as f32 - 1.0) / 2.0;
    let half = 14.5f32;
    let radius = 5.0f32;

    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = (x as f32 - cx).abs() - (half - radius);
            let dy = (y as f32 - cy).abs() - (half - radius);
            let qx = dx.max(0.0);
            let qy = dy.max(0.0);
            let dist = (qx * qx + qy * qy).sqrt() - radius;
            let idx = (y * SIZE + x) * 4;
            if dist <= 0.5 {
                let alpha = if dist < -0.5 {
                    255u8
                } else {
                    ((0.5 - dist).clamp(0.0, 1.0) * 255.0) as u8
                };
                // Subtle top-to-bottom shading
                let shade = 1.0 - (y as f32 / SIZE as f32) * 0.16;
                rgba[idx] = (bg_r as f32 * shade) as u8;
                rgba[idx + 1] = (bg_g as f32 * shade) as u8;
                rgba[idx + 2] = (bg_b as f32 * shade) as u8;
                rgba[idx + 3] = alpha;
            }
        }
    }

    // Draw 2-digit RAM percentage scaled 2x (each digit = 10x14, gap = 2 -> width = 22, x0 = 5, y0 = 9).
    let tens = (pct / 10) as usize;
    let ones = (pct % 10) as usize;
    if pct >= 10 {
        draw_digit(&mut rgba, tens, 5, 9, 2);
        draw_digit(&mut rgba, ones, 17, 9, 2);
    } else {
        draw_digit(&mut rgba, ones, 11, 9, 2);
    }

    Image::new_owned(rgba, SIZE as u32, SIZE as u32)
}

fn draw_digit(rgba: &mut [u8], digit: usize, x0: usize, y0: usize, scale: usize) {
    let glyph = DIGITS_5X7[digit.min(9)];
    for (row, &bits) in glyph.iter().enumerate() {
        for col in 0..5 {
            if ((bits >> (4 - col)) & 1) != 0 {
                for sy in 0..scale {
                    for sx in 0..scale {
                        let px = x0 + col * scale + sx;
                        let py = y0 + row * scale + sy;
                        if px < SIZE && py < SIZE {
                            let idx = (py * SIZE + px) * 4;
                            rgba[idx] = 255;
                            rgba[idx + 1] = 255;
                            rgba[idx + 2] = 255;
                            rgba[idx + 3] = 255;
                        }
                    }
                }
            }
        }
    }
}

/// Formats a compact real-time tooltip for the Windows system tray icon.
pub fn format_tray_tooltip(
    is_zh: bool,
    cpu_pct: f32,
    ram_pct: f32,
    used_bytes: u64,
    total_bytes: u64,
    mode: &str,
    rules_enabled: bool,
) -> String {
    let used_gb = used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let total_gb = total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    if is_zh {
        format!(
            "Rust 系统优化工具\nCPU: {:.1}% | 内存: {:.1}% ({:.1}/{:.1} GiB)\n模式: {} | 规则: {}",
            cpu_pct,
            ram_pct,
            used_gb,
            total_gb,
            mode,
            if rules_enabled { "开启" } else { "暂停" }
        )
    } else {
        format!(
            "Rust System Optimizer\nCPU: {:.1}% | RAM: {:.1}% ({:.1}/{:.1} GiB)\nMode: {} | Rules: {}",
            cpu_pct,
            ram_pct,
            used_gb,
            total_gb,
            mode,
            if rules_enabled { "ON" } else { "Paused" }
        )
    }
}
