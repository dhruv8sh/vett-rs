//! Screen helpers for tests.

/// Row `y` of the screen as text.
pub fn line_text(buffer: &ratatui::buffer::Buffer, y: u16) -> String {
    (0..buffer.area.width)
        .map(|x| buffer[(x, y)].symbol())
        .collect()
}

/// Where `text` first shows on screen (its first cell), top to bottom.
pub fn find_text(buffer: &ratatui::buffer::Buffer, text: &str) -> Option<(u16, u16)> {
    (0..buffer.area.height).find_map(|y| {
        let cells: Vec<&str> = (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect();
        let wanted: Vec<String> = text.chars().map(String::from).collect();
        cells
            .windows(wanted.len())
            .position(|w| w.iter().zip(&wanted).all(|(a, b)| a == b))
            .map(|x| (u16::try_from(x).unwrap(), y))
    })
}
