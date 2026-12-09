//! Native Start screen (TASKS_RUST R2.16).

use std::path::PathBuf;

use gpui::{Entity, ExternalPaths, IntoElement, SharedString, div, prelude::*, px, rgb, svg};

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
    icon: &'static str,
}

const TILES: &[Tile] = &[
    Tile {
        id: "start-merge",
        title_key: "start.merge",
        text_key: "start.mergeText",
        icon: "icons/combine.svg",
    },
    Tile {
        id: "start-split",
        title_key: "start.split",
        text_key: "start.splitText",
        icon: "icons/scissors.svg",
    },
    Tile {
        id: "start-scan",
        title_key: "start.scanTitle",
        text_key: "start.scanText",
        icon: "icons/scan-line.svg",
    },
    Tile {
        id: "start-sign",
        title_key: "soon.sign",
        text_key: "start.signText",
        icon: "icons/file-signature.svg",
    },
    Tile {
        id: "start-stamp",
        title_key: "soon.stamp",
        text_key: "start.stampText",
        icon: "icons/stamp.svg",
    },
    Tile {
        id: "start-compress",
        title_key: "soon.compress",
        text_key: "start.compressText",
        icon: "icons/shrink.svg",
    },
];

/// Màn hình Start (tối giản, monochrome + màu nhấn thương hiệu `#e5533d`).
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
    // Vùng nội dung tối đa 840 px (3 cột cân đối cho 6 tác vụ).
    let inner_width = (width.min(912.0) - 72.0).max(272.0);
    let gap = 12.0;
    let columns = columns_for_width(inner_width, gap);
    let tile_width = ((inner_width - gap * (columns - 1) as f32) / columns as f32).max(0.0);

    let surface_2 = theme::hex(if dark {
        chef_theme::dark::C_SURFACE_2
    } else {
        chef_theme::light::C_SURFACE_2
    });
    let surface_sunken = theme::hex(if dark {
        chef_theme::dark::C_SURFACE_SUNKEN
    } else {
        chef_theme::light::C_SURFACE_SUNKEN
    });
    let border_strong = theme::hex(if dark {
        chef_theme::dark::C_BORDER_STRONG
    } else {
        chef_theme::light::C_BORDER_STRONG
    });
    let accent_hover = theme::hex(if dark {
        chef_theme::dark::C_ACCENT_HOVER
    } else {
        chef_theme::light::C_ACCENT_HOVER
    });
    let brand_color = theme::hex(if dark {
        chef_theme::dark::C_BRAND
    } else {
        chef_theme::light::C_BRAND
    });
    let on_accent = theme::hex(if dark {
        chef_theme::dark::C_TEXT_ON_ACCENT
    } else {
        chef_theme::light::C_TEXT_ON_ACCENT
    });
    let danger_text = theme::hex(if dark {
        chef_theme::dark::C_DANGER
    } else {
        chef_theme::light::C_DANGER
    });

    let mut tile_rows = Vec::new();
    for chunk in TILES.chunks(columns) {
        let mut row = div().w_full().flex().flex_row().gap(px(gap));
        for tile in chunk {
            let title = i18n::t(tile.title_key);
            let text = i18n::t(tile.text_key);
            let tile_id = tile.id;
            let host_for_click = host.clone();
            let card = div()
                .id(tile.id)
                .w(px(tile_width))
                .h(px(84.0))
                .overflow_hidden()
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .p(px(14.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(rgb(colors.border))
                .bg(rgb(colors.surface))
                .text_color(rgb(colors.text))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(surface_2)).border_color(rgb(border_strong)))
                .on_click(move |_, window, cx| {
                    host_for_click.update(cx, |host, cx| {
                        host.launch_start_task(tile_id, window, cx);
                    });
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            svg()
                                .path(tile.icon)
                                .size(px(16.0))
                                .flex_none()
                                .text_color(rgb(colors.text)),
                        )
                        .child(
                            div()
                                .text_size(px(chef_theme::shared::TEXT_MD))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(colors.text))
                                .child(title),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .text_size(px(chef_theme::shared::TEXT_SM))
                        .text_color(rgb(colors.text_2))
                        .child(text),
                );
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
                        .h(px(44.0))
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .px(px(12.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(colors.canvas)))
                        .on_click(move |_, window, cx| {
                            host_for_click.update(cx, |host, cx| {
                                host.open_paths(vec![PathBuf::from(path.clone())], window, cx)
                            });
                        })
                        .child(
                            div()
                                .w(px(28.0))
                                .h(px(28.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.0))
                                .bg(rgb(surface_sunken))
                                .child(
                                    svg()
                                        .path("icons/file-text.svg")
                                        .size(px(15.0))
                                        .text_color(rgb(colors.text_2)),
                                ),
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
            let description = truncate_copy(
                tile.flow
                    .get("description")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(""),
                110,
            );
            let border = colors.border;
            cards.push(
                div()
                    .id(SharedString::from(format!("start-workflow-{index}")))
                    .w(px(tile_width))
                    .h(px(84.0))
                    .overflow_hidden()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p(px(14.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(rgb(border))
                    .bg(rgb(colors.surface))
                    .text_color(rgb(colors.text))
                    .drag_over::<ExternalPaths>(move |style, _, _, _| {
                        style.border_color(rgb(colors.accent))
                    })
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
            .child(section_title("start.workflows", colors.text))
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
                .gap(px(28.0))
                .py(px(36.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(16.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(14.0))
                                .child(
                                    div()
                                        .w(px(36.0))
                                        .h(px(36.0))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(8.0))
                                        .bg(rgb(brand_color))
                                        .child(
                                            svg()
                                                .path("icons/file-text.svg")
                                                .size(px(20.0))
                                                .text_color(rgb(on_accent)),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.0))
                                        .child(
                                            div()
                                                .text_size(px(chef_theme::shared::TEXT_XL))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(rgb(colors.text))
                                                .child(i18n::t("start.title")),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(chef_theme::shared::TEXT_SM))
                                                .text_color(rgb(colors.text_2))
                                                .child(i18n::t("start.subtitle")),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .id("start-open")
                                .h(px(32.0))
                                .px(px(14.0))
                                .flex_none()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .bg(rgb(colors.accent))
                                .hover(|style| style.bg(rgb(accent_hover)))
                                .text_size(px(chef_theme::shared::TEXT_MD))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(on_accent))
                                .child(
                                    svg()
                                        .path("icons/folder-open.svg")
                                        .size(px(15.0))
                                        .flex_none()
                                        .text_color(rgb(on_accent)),
                                )
                                .child(i18n::t("start.open"))
                                .on_click(move |_, window, cx| {
                                    open_host.update(cx, |host, cx| host.open_dialog(window, cx));
                                }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .child(section_title("start.tasks", colors.text))
                        .child(div().flex().flex_col().gap(px(12.0)).children(tile_rows)),
                )
                .children(workflow_section)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .child(section_title("start.recent", colors.text))
                        .child(
                            div()
                                .w_full()
                                .p(px(6.0))
                                .rounded(px(8.0))
                                .border_1()
                                .border_color(rgb(colors.border))
                                .bg(rgb(colors.surface))
                                .when(recent.is_empty(), |this| {
                                    this.child(
                                        div()
                                            .w_full()
                                            .h(px(72.0))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_center()
                                            .gap(px(8.0))
                                            .text_size(px(chef_theme::shared::TEXT_SM))
                                            .text_color(rgb(colors.text_2))
                                            .child(
                                                svg()
                                                    .path("icons/file-text.svg")
                                                    .size(px(16.0))
                                                    .text_color(rgb(colors.text_2)),
                                            )
                                            .child(i18n::t("start.dropHint")),
                                    )
                                })
                                .children(recent_rows),
                        ),
                )
                .children(message.map(|text| {
                    div()
                        .w_full()
                        .text_color(rgb(danger_text))
                        .child(text.to_string())
                })),
        )
}

fn section_title(key: &str, color: u32) -> impl IntoElement {
    div()
        .text_size(px(chef_theme::shared::TEXT_SM))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgb(color))
        .child(i18n::t(key))
}

fn truncate_copy(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}…", head.trim_end())
    } else {
        head
    }
}

fn columns_for_width(inner_width: f32, gap: f32) -> usize {
    (((inner_width.max(0.0) + gap.max(0.0)) / (208.0 + gap.max(0.0))).floor() as usize).clamp(1, 3)
}

#[cfg(test)]
mod tests {
    use super::columns_for_width;

    #[test]
    fn start_tile_columns_match_css_auto_fill_at_narrow_medium_and_wide_widths() {
        assert_eq!(columns_for_width(728.0, 12.0), 3); // 800 px outer width
        assert_eq!(columns_for_width(840.0, 12.0), 3); // capped at 3 columns for 3x2 grid
        assert_eq!(columns_for_width(500.0, 12.0), 2);
        assert_eq!(columns_for_width(300.0, 12.0), 1);
    }
}
