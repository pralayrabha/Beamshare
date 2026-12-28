use qrcode::render::svg;
use qrcode::QrCode;

use crate::BeamDropError;

/// Render a crisp, offline-safe SVG QR code for embedding directly in the web UI.
pub fn render_svg_qr(data: &str) -> Result<String, BeamDropError> {
    let code = QrCode::new(data.as_bytes()).map_err(|e| BeamDropError::BadRequest(e.to_string()))?;
    let image = code
        .render::<svg::Color<'_>>()
        .min_dimensions(220, 220)
        .quiet_zone(true)
        .dark_color(svg::Color("#141821"))
        .light_color(svg::Color("#ffffff"))
        .build();
    Ok(image)
}

/// Render a compact Unicode half-block QR code for Windows PowerShell / Linux terminals.
pub fn render_terminal_qr(data: &str) -> Result<String, BeamDropError> {
    let code = QrCode::new(data.as_bytes()).map_err(|e| BeamDropError::BadRequest(e.to_string()))?;
    let width = code.width();
    let colors = code.to_colors();
    let is_dark = |x: isize, y: isize| -> bool {
        if x < 0 || y < 0 || x >= width as isize || y >= width as isize {
            return false;
        }
        matches!(colors[(y as usize) * width + (x as usize)], qrcode::Color::Dark)
    };

    let quiet = 2isize;
    let mut out = String::new();
    let mut y = -quiet;
    while y < (width as isize) + quiet {
        for x in -quiet..(width as isize) + quiet {
            let top = is_dark(x, y);
            let bottom = is_dark(x, y + 1);
            let ch = match (top, bottom) {
                (true, true) => ' ',
                (true, false) => '▄',
                (false, true) => '▀',
                (false, false) => '█',
            };
            out.push(ch);
        }
        out.push('\n');
        y += 2;
    }
    Ok(out)
}
