//! Crisp architectural SVG vector icons rendered natively via `iced::widget::svg`.

use iced::widget::svg;
use iced::{Color, Length};

fn icon_widget<'a>(bytes: &'static [u8], size: f32, color: Color) -> svg::Svg<'a> {
    svg(svg::Handle::from_memory(bytes))
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .style(move |_theme, _status| svg::Style { color: Some(color) })
}

pub fn select<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M5 3l14 9-6.5 1.8L9.5 20 5 3z"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn rect<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linejoin="round"><rect x="3.5" y="5.5" width="17" height="13" rx="1"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn circle<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9"><circle cx="12" cy="12" r="8"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn triangle<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linejoin="round"><path d="M4.5 19.5V4.5l15 15z"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn l_shape<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linejoin="round"><path d="M4.5 4.5h6.5v8.5h8.5v6.5h-15z"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn undo<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M9 14L4 9l5-5"/><path d="M4 9h10.5a5.5 5.5 0 0 1 0 11H11"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn redo<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M15 14l5-5-5-5"/><path d="M20 9H9.5a5.5 5.5 0 0 0 0 11H13"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn lock<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn unlock<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 7.7-1.5"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn fit<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn help<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9.5"/><path d="M9.5 9.2a2.7 2.7 0 0 1 5.2.9c0 1.8-2.7 2.2-2.7 3.7"/><circle cx="12" cy="17.2" r="0.6" fill="currentColor"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn plus<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn trash<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 7h16M10 11v6M14 11v6M6 7l1 12a2 2 0 0 0 2 2h6a2 2 0 0 0 2-2l1-12M9 7V4h6v3"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn pencil<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L8 18l-4 1 1-4z"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn duplicate<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="9" width="11" height="11" rx="1.5"/><path d="M5 15H4a1.5 1.5 0 0 1-1.5-1.5v-9A1.5 1.5 0 0 1 4 3h9A1.5 1.5 0 0 1 14.5 4.5V5"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn chevron_left<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 6l-6 6 6 6"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn layers<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l9 5-9 5-9-5 9-5z"/><path d="M3 13l9 5 9-5"/><path d="M3 17l9 5 9-5"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn export<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3v12"/><path d="M7.5 7.5L12 3l4.5 4.5"/><path d="M4 14.5V19a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-4.5"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn free_draw<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M5 18L4 7l9-3 7 6-4 9z"/><circle cx="4" cy="7" r="1.6" fill="currentColor"/><circle cx="13" cy="4" r="1.6" fill="currentColor"/><circle cx="20" cy="10" r="1.6" fill="currentColor"/><circle cx="16" cy="19" r="1.6" fill="currentColor"/><circle cx="5" cy="18" r="1.6" fill="currentColor"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn glue<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M10 13a4.5 4.5 0 0 0 6.4 0l2.6-2.6a4.5 4.5 0 0 0-6.4-6.4L11 5.6"/><path d="M14 11a4.5 4.5 0 0 0-6.4 0L5 13.6a4.5 4.5 0 0 0 6.4 6.4L13 18.4"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn rotate_tool<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M20 12a8 8 0 1 1-2.4-5.7"/><path d="M20 4v4.8h-4.8"/><circle cx="12" cy="12" r="1.8" fill="currentColor"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn snap_toggle<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="4" width="16" height="16" rx="1.5"/><rect x="2" y="2" width="5" height="5" fill="currentColor"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn chevron_up<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><path d="M6 15l6-6 6 6"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn chevron_down<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><path d="M6 9l6 6 6-6"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn check<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 12.5l5 5 10-11"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn osnap_vertex<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M7 17L17 7"/><rect x="14.5" y="4" width="5.5" height="5.5"/><rect x="4" y="14.5" width="5.5" height="5.5"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn osnap_midpoint<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M4 20L20 4"/><path d="M12 7.5l4.2 7.2H7.8z"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn osnap_center<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"><circle cx="12" cy="12" r="7.5" stroke-dasharray="3 2.5"/><path d="M12 8.5v7M8.5 12h7"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn osnap_intersection<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M5 5l14 14M19 5L5 19"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn osnap_m2p<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M5 17L19 7" stroke-dasharray="3 2.5"/><circle cx="5" cy="17" r="2.2"/><circle cx="19" cy="7" r="2.2"/><path d="M12 8.2l3.6 6.2H8.4z" fill="currentColor" fill-opacity="0.22"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn osnap_none<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"><circle cx="12" cy="12" r="8"/><path d="M6.5 17.5L17.5 6.5"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn import_media<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M4 16v3a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-3"/><path d="M12 4v11"/><path d="M8 11l4 4 4-4"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn scale_ruler<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M3 15l12-12 6 6-12 12H3v-6z"/><path d="M9.5 8.5l2 2M12.5 5.5l2 2M6.5 11.5l2 2"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn osnap_edge<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M4 18L20 6"/><path d="M12 7.5L16.5 12 12 16.5 7.5 12z"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn osnap_extension<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M3 12h18" stroke-dasharray="4 3"/><circle cx="7" cy="12" r="2" fill="currentColor"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn osnap_perpendicular<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 18.5h17"/><path d="M12 18.5V5.5"/><path d="M12 13h5.5v5.5"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn osnap_parallel<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M5 19L15 5"/><path d="M10 19L20 5"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn osnap_grid<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><path d="M4 9h16M4 15h16M9 4v16M15 4v16"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn annot_line<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 19L19 5"/><path d="M12 5h7v7"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn annot_text<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 6V4h14v2"/><path d="M12 4v16"/><path d="M9 20h6"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn annot_scribble<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M3 16c2-5 4-5 6 0s4 5 6-2 4-8 6-4"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn annot_highlighter<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M9 11l-5 5v3h3l5-5"/><path d="M14 4l6 6-7 7-6-6z"/><path d="M3 20h18" stroke-opacity="0.55"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn annot_symbol<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12h-5l-1.3 3.2-1.8-6.4-2.2 8.2-2.2-8.2-1.6 3.2H4"/><path d="M7.5 9L3.5 12l4 3"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn eye<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 12s3.5-6.5 9.5-6.5S21.5 12 21.5 12s-3.5 6.5-9.5 6.5S2.5 12 2.5 12z"/><circle cx="12" cy="12" r="3"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn settings<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3.2"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 1 1 0 4h-.09c-.66 0-1.25.4-1.51 1z"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn save<'a>(size: f32, color: Color) -> svg::Svg<'a> {
    const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M5 3h11l4 4v12a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z"/><path d="M17 21v-7H7v7"/><path d="M7 3v5h8"/></svg>"#;
    icon_widget(SVG, size, color)
}

pub fn app_brand<'a>(size: f32) -> svg::Svg<'a> {
    const BRAND_SVG: &[u8] = include_bytes!("../assets/architect-io.svg");
    svg(svg::Handle::from_memory(BRAND_SVG))
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
}
