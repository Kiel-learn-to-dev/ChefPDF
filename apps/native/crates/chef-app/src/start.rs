//! Native Start screen (TASKS_RUST R2.16).

use std::path::PathBuf;

use gpui::{Entity, ExternalPaths, IntoElement, SharedString, div, prelude::*, px, rgb};

use crate::drop_workflow::WorkflowTile;
use crate::settings::RecentFile;
use crate::tabs_host::DocumentHost;
use crate::theme;
use chef_ui::{
    a11y::{self, Registered},
    i18n,
};

struct Tile {
    id: &'static str,
    title_key: &'static str,
    text_key: &'static str,
    glyph: &'static str,
    tone: u32,
    enabled: bool,
}

const TILES: &[Tile] = &[
    Tile {
        id: "start-open",
        title_key: "start.open",
        text_key: "start.openText",
        glyph: "＋",
        tone: 0x2f6be4,
        enabled: true,
    },
    Tile {
        id: "start-merge",
        title_key: "start.merge",
        text_key: "start.mergeText",
        glyph: "⇄",
        tone: 0x1f9d61,
        enabled: false,
    },
    Tile {
        id: "start-split",
        title_key: "start.split",
        text_key: "start.splitText",
        glyph: "✂",
        tone: 0x7a4fe0,
        enabled: false,
    },
    Tile {
        id: "start-scan",
        title_key: "start.scanTitle",
        text_key: "start.scanText",
        glyph: "▤",
        tone: 0xb7791f,
        enabled: false,
    },
    Tile {
        id: "start-sign",
        title_key: "soon.sign",
        text_key: "start.signText",
        glyph: "✓",
        tone: 0xd6455d,
        enabled: false,
    },
    Tile {
        id: "start-stamp",
        title_key: "soon.stamp",
        text_key: "start.stampText",
        glyph: "▣",
        tone: 0x138a8a,
        enabled: false,
    },
    Tile {
        id: "start-compress",
        title_key: "soon.compress",
        text_key: "start.compressText",
        glyph: "⇣",
        tone: 0x5a6475,
        enabled: false,
    },
];

/// A document-free landing view with working open/recent paths and explicitly disabled future tiles.
pub fn build(
    host: Entity<DocumentHost>,
    recent: &[RecentFile],
    width: f32,
    dark: bool,
    message: Option<&str>,
    workflows: &[WorkflowTile],
    workflow_message: Option<&str>,
) -> impl IntoElement {
    let colors = theme::palette(dark);
    let width = width.max(320.0);
    // Match `.start__inner`: a 980 px border-box with 36 px side padding.
    let inner_width = (width.min(980.0) - 72.0).max(272.0);
    let gap = 12.0;
    let columns = columns_for_width(inner_width, gap);
    let tile_width = ((inner_width - gap * (columns - 1) as f32) / columns as f32).max(0.0);

    let mut tile_rows = Vec::new();
    for chunk in TILES.chunks(columns) {
        let mut row = div().w_full().flex().flex_row().gap(px(gap));
        for tile in chunk {
            let title = i18n::t(tile.title_key);
            let text = i18n::t(tile.text_key);
            let host_for_click = host.clone();
            let mut card = div()
                .id(tile.id)
                .w(px(tile_width))
                .min_h(px(132.0))
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .p(px(16.0))
                .rounded(px(14.0))
                .border_1()
                .border_color(rgb(colors.border))
                .bg(rgb(if tile.enabled {
                    colors.surface
                } else {
                    colors.canvas
                }))
                .text_color(rgb(colors.text));
            let tile_icon_bg = blend(tile.tone, colors.canvas, if dark { 0.18 } else { 0.12 });
            let icon_color = if tile.enabled {
                tile.tone
            } else {
                disabled_icon_color(tile.tone, colors.canvas)
            };
            let icon_bg = if tile.enabled {
                tile_icon_bg
            } else {
                disabled_icon_color(tile_icon_bg, colors.canvas)
            };
            card = card.child(
                div()
                    .w(px(42.0))
                    .h(px(42.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(10.0))
                    .mb(px(8.0))
                    .bg(rgb(icon_bg))
                    .text_size(px(22.0))
                    .text_color(rgb(icon_color))
                    .child(tile.glyph),
            );
            card = card.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(chef_theme::shared::TEXT_LG))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(if tile.enabled {
                        colors.text
                    } else {
                        colors.text_2
                    }))
                    .child(title),
            );
            card = card.child(
                div()
                    .flex_1()
                    .text_size(px(chef_theme::shared::TEXT_SM))
                    .text_color(rgb(colors.text_2))
                    .child(text),
            );
            if tile.enabled {
                card = card
                    .cursor_pointer()
                    .border_color(rgb(if dark { 0x626b7a } else { 0xc5ccda }))
                    .on_click(move |_, window, cx| {
                        host_for_click.update(cx, |host, cx| host.open_dialog(window, cx));
                    });
            } else {
                // Replicate StartScreen.css: grayscale is limited to the disabled tile icon.
                card = card.border_dashed().child(
                    div()
                        .text_size(px(chef_theme::shared::TEXT_SM))
                        .text_color(rgb(colors.text_2))
                        .child(i18n::t("start.notAvailable")),
                );
            }
            row = row.child(card);
        }
        tile_rows.push(row);
    }

    let mut recent_rows = Vec::new();
    for (index, entry) in recent.iter().take(8).enumerate() {
        let host_for_click = host.clone();
        let path = entry.path.clone();
        let control_id = format!("start-recent-{index}");
        a11y::register(Registered {
            id: control_id.clone(),
            role: "button",
            name: entry.name.clone(),
            disabled: false,
            focused: false,
            hovered: false,
            checked: None,
            value: None,
            bounds: None,
        });
        let bounds_key = control_id.clone();
        let dirname = PathBuf::from(&entry.path)
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned())
            .unwrap_or_default();
        recent_rows.push(
            div()
                .w_full()
                .child(
                    div()
                        .id(control_id)
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .px(px(12.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(colors.canvas)))
                        .on_click(move |_, window, cx| {
                            host_for_click.update(cx, |host, cx| {
                                host.open_paths(vec![PathBuf::from(path.clone())], window, cx)
                            });
                        })
                        .child(
                            div()
                                .w(px(30.0))
                                .h(px(30.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(8.0))
                                .bg(rgb(if dark { 0x472e36 } else { 0xfce8ec }))
                                .text_color(rgb(if dark { 0xf08a9b } else { 0x2f6be4 }))
                                .text_size(px(chef_theme::shared::TEXT_SM))
                                .child("PDF"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .w_full()
                                        .text_size(px(chef_theme::shared::TEXT_MD))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_ellipsis()
                                        .child(entry.name.clone()),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .text_size(px(chef_theme::shared::TEXT_SM))
                                        .text_color(rgb(colors.text_2))
                                        .text_ellipsis()
                                        .child(dirname),
                                ),
                        )
                        .child(
                            div()
                                .w(px(125.0))
                                .flex_none()
                                .text_size(px(chef_theme::shared::TEXT_SM))
                                .text_color(rgb(colors.text_2))
                                .text_right()
                                .child(SharedString::from(entry.opened_at.clone())),
                        ),
                )
                .on_children_prepainted(move |bounds, _, _| {
                    if let Some(bounds) = bounds.first() {
                        a11y::set_bounds(&bounds_key, *bounds);
                    }
                }),
        );
    }

    let workflow_section = (!workflows.is_empty()).then(|| {
        let mut cards = Vec::new();
        for (index, tile) in workflows.iter().enumerate() {
            let host_for_drop = host.clone();
            let description = tile
                .flow
                .get("description")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string();
            let border = colors.border;
            cards.push(
                div()
                    .id(SharedString::from(format!("start-workflow-{index}")))
                    .w(px(tile_width))
                    .min_h(px(96.0))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p(px(16.0))
                    .rounded(px(14.0))
                    .border_1()
                    .border_color(rgb(border))
                    .bg(rgb(colors.surface))
                    .text_color(rgb(colors.text))
                    .drag_over::<ExternalPaths>(|style, _, _, _| style.border_color(rgb(0x7c4dff)))
                    .on_drop(move |paths: &ExternalPaths, window, cx| {
                        let paths = paths.paths().to_vec();
                        host_for_drop.update(cx, |host, cx| {
                            host.run_start_workflow(index, paths, window, cx)
                        });
                    })
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(tile.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(chef_theme::shared::TEXT_SM))
                            .text_color(rgb(colors.text_2))
                            .child(description),
                    ),
            );
        }
        let mut rows = Vec::new();
        let mut iter = cards.into_iter().peekable();
        while iter.peek().is_some() {
            let row: Vec<_> = iter.by_ref().take(columns).collect();
            rows.push(div().w_full().flex().flex_row().gap(px(gap)).children(row));
        }
        div()
            .id("start-workflows")
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(section_title("start.workflows", colors.text_2))
            .child(
                div()
                    .text_size(px(chef_theme::shared::TEXT_SM))
                    .text_color(rgb(colors.text_2))
                    .child(i18n::t("start.workflowHint")),
            )
            .children(workflow_message.map(|text| {
                div()
                    .id("start-workflow-message")
                    .text_color(rgb(colors.text))
                    .child(text.to_string())
            }))
            .child(div().flex().flex_col().gap(px(12.0)).children(rows))
    });

    let open_host = host.clone();
    div()
        .id("start-screen")
        .size_full()
        .overflow_y_scroll()
        .bg(rgb(colors.canvas))
        .flex()
        .justify_center()
        .child(
            div()
                .w(px(inner_width))
                .flex()
                .flex_col()
                .gap(px(32.0))
                .py(px(40.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(16.0))
                        .child(
                            div()
                                .w(px(44.0))
                                .h(px(44.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(14.0))
                                .bg(rgb(if dark { 0x253b62 } else { 0xe8effd }))
                                .text_color(rgb(if dark { 0x8fb3f7 } else { 0x2f6be4 }))
                                .text_size(px(chef_theme::shared::TEXT_2XL))
                                .font_weight(gpui::FontWeight::BOLD)
                                .child("C"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .text_size(px(chef_theme::shared::TEXT_2XL))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(colors.text))
                                        .child(i18n::t("start.title")),
                                )
                                .child(
                                    div()
                                        .text_size(px(chef_theme::shared::TEXT_LG))
                                        .text_color(rgb(colors.text_2))
                                        .child(i18n::t("start.subtitle")),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(20.0))
                        .child(section_title("start.tasks", colors.text_2))
                        .child(div().flex().flex_col().gap(px(12.0)).children(tile_rows)),
                )
                .children(workflow_section)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(20.0))
                        .child(section_title("start.recent", colors.text_2))
                        .child(
                            div()
                                .w_full()
                                .p(px(6.0))
                                .rounded(px(14.0))
                                .border_1()
                                .border_color(rgb(colors.border))
                                .bg(rgb(colors.surface))
                                .when(recent.is_empty(), |this| {
                                    this.child(
                                        div()
                                            .w_full()
                                            .h(px(92.0))
                                            .flex()
                                            .flex_col()
                                            .items_center()
                                            .justify_center()
                                            .gap(px(8.0))
                                            .text_color(rgb(colors.text_2))
                                            .child("▤")
                                            .child(i18n::t("start.dropHint")),
                                    )
                                    .child(
                                        div()
                                            .id("start-empty-open")
                                            .self_center()
                                            .mb(px(8.0))
                                            .px(px(12.0))
                                            .py(px(7.0))
                                            .rounded(px(8.0))
                                            .cursor_pointer()
                                            .bg(rgb(if dark { 0x253b62 } else { 0xe8effd }))
                                            .text_color(rgb(if dark { 0x8fb3f7 } else { 0x2f6be4 }))
                                            .child(i18n::t("start.open"))
                                            .on_click(move |_, window, cx| {
                                                open_host.update(cx, |host, cx| {
                                                    host.open_dialog(window, cx)
                                                });
                                            }),
                                    )
                                })
                                .children(recent_rows),
                        ),
                )
                .children(message.map(|text| {
                    div()
                        .w_full()
                        .text_color(rgb(if dark { 0xf08a9b } else { 0xb4233d }))
                        .child(text.to_string())
                })),
        )
}

fn section_title(key: &str, color: u32) -> impl IntoElement {
    div()
        .text_size(px(chef_theme::shared::TEXT_SM))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgb(color))
        .child(i18n::t(key).to_uppercase())
}

fn columns_for_width(inner_width: f32, gap: f32) -> usize {
    (((inner_width.max(0.0) + gap.max(0.0)) / (208.0 + gap.max(0.0))).floor() as usize).clamp(1, 4)
}

fn blend(fg: u32, bg: u32, amount: f32) -> u32 {
    let component = |shift: u32| {
        let front = ((fg >> shift) & 0xff) as f32;
        let back = ((bg >> shift) & 0xff) as f32;
        (front * (1.0 - amount) + back * amount).round() as u32
    };
    (component(16) << 16) | (component(8) << 8) | component(0)
}

/// Approximate CSS `grayscale(0.6)` followed by `opacity: 0.7` for disabled tile icons.
fn disabled_icon_color(color: u32, background: u32) -> u32 {
    let channel = |shift: u32| ((color >> shift) & 0xff) as f32;
    let r = channel(16);
    let g = channel(8);
    let b = channel(0);
    let luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let composite = |shift: u32, original: f32| {
        let gray_mix = original * 0.4 + luminance * 0.6;
        let back = ((background >> shift) & 0xff) as f32;
        (gray_mix * 0.7 + back * 0.3).round() as u32
    };
    (composite(16, r) << 16) | (composite(8, g) << 8) | composite(0, b)
}

#[cfg(test)]
mod tests {
    use super::columns_for_width;

    #[test]
    fn start_tile_columns_match_css_auto_fill_at_narrow_medium_and_wide_widths() {
        assert_eq!(columns_for_width(728.0, 12.0), 3); // 800 px outer width
        assert_eq!(columns_for_width(908.0, 12.0), 4); // capped at 980 px
        assert_eq!(columns_for_width(500.0, 12.0), 2);
    }
}
