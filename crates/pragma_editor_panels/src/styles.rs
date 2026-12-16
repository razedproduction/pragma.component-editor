//! The panels' style rules, built once from the widget theme's constants and kept as a UI
//! resource (the same `Arc`s every frame, so unchanged styles cost nothing).

use std::sync::Arc;

use pragma_ui::core::color::Color;
use pragma_ui::core::length::pct;
use pragma_ui::core::props::{Align, Justify};
use pragma_ui::runtime::Im;
use pragma_ui::style::{PointerEvents, Style, StyleRules};
use pragma_ui::widgets::Theme;

/// Bars of the frame-time graph are quantized to this many heights.
pub(crate) const BAR_LEVELS: usize = 24;
/// The graph's height in pixels.
pub(crate) const GRAPH_HEIGHT: f32 = 36.0;

/// Shared style rules of the editor panels.
#[derive(Debug)]
pub(crate) struct PanelStyles {
    pub tree_text: Arc<StyleRules>,
    pub tree_text_muted: Arc<StyleRules>,
    pub mono: Arc<StyleRules>,
    pub graph: Arc<StyleRules>,
    pub bars: Vec<Arc<StyleRules>>,
    pub badge: Arc<StyleRules>,
    pub toolbar: Arc<StyleRules>,
    pub spacer: Arc<StyleRules>,
    pub error: Arc<StyleRules>,
}

impl PanelStyles {
    pub(crate) fn new(t: &Theme) -> Self {
        let r = |s: Style| Arc::new(StyleRules::new(s));
        let text = |size: f32, color: Color| {
            Style::new()
                .font_size(size)
                .color(color)
                .pointer_events(PointerEvents::None)
        };
        #[allow(clippy::cast_precision_loss)]
        let bars = (0..=BAR_LEVELS)
            .map(|k| {
                let h = 1.0 + (GRAPH_HEIGHT - 1.0) * k as f32 / BAR_LEVELS as f32;
                let color = if k.saturating_mul(3) > BAR_LEVELS.saturating_mul(2) {
                    Color::rgb(0xf0, 0xb4, 0x3c)
                } else {
                    t.accent
                };
                r(Style::new().size(3.0, h).shrink(0.0).background(color))
            })
            .collect();
        Self {
            tree_text: r(text(13.0, t.text).no_wrap()),
            tree_text_muted: r(text(12.0, t.text_muted).no_wrap()),
            mono: r(text(12.0, t.text).no_wrap()),
            graph: r(Style::new()
                .row()
                .gap(1.0)
                .align_items(Align::End)
                .height(GRAPH_HEIGHT)
                .padding(2.0)
                .background(t.field)
                .radius(3.0)),
            bars,
            badge: r(text(12.0, t.text_on_accent)
                .no_wrap()
                .padding_xy(6.0, 1.0)
                .radius(3.0)
                .background(t.accent)),
            toolbar: r(Style::new()
                .row()
                .gap(6.0)
                .align_items(Align::Center)
                .justify(Justify::Start)
                .width(pct(100.0))),
            spacer: r(Style::new().grow(1.0)),
            error: r(text(12.0, t.error).no_wrap()),
        }
    }

    /// The styles of `im`'s UI, made on first use.
    pub(crate) fn of(im: &mut Im<'_>) -> Arc<Self> {
        if let Some(s) = im.ui().resource::<Arc<Self>>() {
            return Arc::clone(s);
        }
        let s = Arc::new(Self::new(&Theme::dark()));
        im.ui_mut().insert_resource(Arc::clone(&s));
        s
    }
}
