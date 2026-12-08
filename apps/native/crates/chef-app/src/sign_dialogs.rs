//! Hộp thoại "Ký tài liệu" viết tay (TASKS_RUST R6.17, R6.14, R6.21 một phần; FEATURES I26, I27): ký
//! bằng file chứng thư `.pfx`/`.p12` với `sign.pades`, qua `ApplyRevision` (một bước mới, sau đó tài
//! liệu chuyển sang trạng thái đã ký). Chọn file, mật khẩu (ẩn, không lưu; lõi không ghi vào nhật ký),
//! lý do, nơi ký, cấp độ (B-B hoặc B-T với máy chủ TSA trong Cài đặt) và vị trí (ẩn hoặc góc phải dưới
//! trang đang xem). Tham số do `sign_request::build_sign_request` dựng.
//!
//! Chưa có: chứng thư trong kho Windows và token (R6.04–R6.06), kéo khung lên trang, ô ký sẵn, chữ mốc
//! (R6.17, R6.20), mẫu chữ ký (R6.07–R6.13), ký nhiều người (R6.23), nhớ lý do đã nhập (R6.14).

use chef_ui::button::{Button, Size};
use chef_ui::choice::{ToggleGroup, ToggleItem};
use chef_ui::dialog::Width;
use chef_ui::form::TextField;
use chef_ui::i18n::{t, t_with};
use chef_ui::task_dialog::TaskDialog;
use chef_ui::text_input::TextInput;
use gpui::{
    AnyView, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render,
    Subscription, Window, div, prelude::*, px, rgba,
};
use serde_json::Value;

use crate::custom_dialogs::{self, Custom};
use crate::process::{Colors, ProcessContext, ProcessEvent, ProcessView, Runner, wire};
use crate::sign_request::{
    CertifyMode, DigestName, ResolvedPlacement, SignLevel, SignOptionsDraft, SignRequestError,
    SignerChoice, build_sign_request,
};
use crate::viewer::Viewer;

/// Hộp chữ ký nhìn thấy: 50 × 20 mm, lề 36 pt.
const BOX_W_PT: f64 = 50.0 * 72.0 / 25.4;
const BOX_H_PT: f64 = 20.0 * 72.0 / 25.4;
const MARGIN_PT: f64 = 36.0;

/// Hộp ở góc phải dưới của trang rộng `width` × cao `height` pt (gốc dưới trái). Trang quá nhỏ thì
/// thu hộp lại để luôn nằm trong trang.
pub fn bottom_right_rect(width: f64, height: f64) -> [f64; 4] {
    let bw = BOX_W_PT.min((width - 2.0 * MARGIN_PT).max(20.0));
    let bh = BOX_H_PT.min((height - 2.0 * MARGIN_PT).max(10.0));
    let x2 = (width - MARGIN_PT).max(bw);
    let y1 = MARGIN_PT.min((height - bh).max(0.0));
    [x2 - bw, y1, x2, y1 + bh]
}

/// Địa chỉ TSA từ giá trị `tsaUrls` của cài đặt (mảng chuỗi); bỏ phần không phải chuỗi hay rỗng.
pub fn tsa_urls_of(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

pub struct SignDocDialog {
    ctx: ProcessContext,
    pfx_path: Option<String>,
    password: Entity<TextInput>,
    reason: Entity<TextInput>,
    location: Entity<TextInput>,
    /// 0 = ẩn, 1 = góc phải dưới.
    placement: usize,
    /// 0 = B-B, 1 = B-T.
    level: usize,
    tsa_urls: Vec<String>,
    error: Option<String>,
    pick_focus: FocusHandle,
    placement_focus: Vec<FocusHandle>,
    level_focus: Vec<FocusHandle>,
    return_to: FocusHandle,
    runner: Runner,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ProcessEvent> for SignDocDialog {}

impl ProcessView for SignDocDialog {
    fn runner(&self) -> &Runner {
        &self.runner
    }

    fn runner_mut(&mut self) -> &mut Runner {
        &mut self.runner
    }

    fn context(&self) -> &ProcessContext {
        &self.ctx
    }
}

impl SignDocDialog {
    fn new(
        ctx: ProcessContext,
        tsa_urls: Vec<String>,
        return_to: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            ctx,
            pfx_path: None,
            password: cx.new(|cx| {
                let mut input = TextInput::new(cx, t("signDoc.password"));
                input.set_secure(true, cx);
                input
            }),
            reason: cx.new(|cx| TextInput::new(cx, t("signDoc.reason"))),
            location: cx.new(|cx| TextInput::new(cx, t("signDoc.location"))),
            placement: 0,
            level: 0,
            tsa_urls,
            error: None,
            pick_focus: cx.focus_handle(),
            placement_focus: (0..2).map(|_| cx.focus_handle()).collect(),
            level_focus: (0..2).map(|_| cx.focus_handle()).collect(),
            return_to,
            runner: Runner::default(),
            _subs: Vec::new(),
        }
    }

    fn pick(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = crate::dialogs::open_pfx(self.ctx.initial_dir.as_deref()) {
            self.pfx_path = Some(path.display().to_string());
            self.error = None;
            cx.notify();
        }
    }

    fn can_run(&self) -> bool {
        !self.runner.running && self.pfx_path.is_some()
    }

    /// Mật khẩu chỉ nằm trong tham số của bước ký; ô nhập được xóa ngay khi gửi.
    fn run(&mut self, cx: &mut Context<Self>) {
        if !self.can_run() {
            return;
        }
        let Some(pfx_path) = self.pfx_path.clone() else {
            self.error = Some(t("signDoc.noFileError"));
            cx.notify();
            return;
        };
        let password = self.password.read(cx).text().to_string();
        let level = if self.level == 1 {
            SignLevel::BT
        } else {
            SignLevel::BB
        };
        let options = SignOptionsDraft {
            level,
            digest: DigestName::Sha256,
            tsa_urls: self.tsa_urls.clone(),
            reason: self.reason.read(cx).text().to_string(),
            location: self.location.read(cx).text().to_string(),
            contact: String::new(),
            certify: CertifyMode::None,
            template: None,
        };
        let page = self.ctx.target_pages.first().copied().unwrap_or(0);
        let placement = (self.placement == 1).then(|| {
            let (w, h) = self
                .ctx
                .page_sizes
                .get(page)
                .copied()
                .unwrap_or((595.0, 842.0));
            ResolvedPlacement {
                page: page as u64,
                rect: bottom_right_rect(w as f64, h as f64),
                field_name: None,
            }
        });
        let signer = SignerChoice::Pfx {
            pfx_path,
            password: (!password.is_empty()).then_some(password),
        };
        match build_sign_request(&signer, &options, placement.as_ref()) {
            Ok(request) => {
                self.password.update(cx, |input, cx| input.set_text("", cx));
                cx.emit(ProcessEvent::ApplyRevision {
                    op_id: request.op_id,
                    params: request.params,
                });
            }
            Err(SignRequestError::NeedsTsa) => {
                self.error = Some(t("signDoc.needsTsa"));
                cx.notify();
            }
            Err(_) => {
                self.error = Some(t("signDoc.noFileError"));
                cx.notify();
            }
        }
    }
}

impl Render for SignDocDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.ctx.dark;
        let colors = Colors::of(dark);
        let entity = cx.entity();
        let small = chef_theme::shared::TEXT_SM;

        let pick_entity = entity.clone();
        let placement_entity = entity.clone();
        let level_entity = entity.clone();
        let placement_items = ["signDoc.hidden", "signDoc.bottomRight"]
            .iter()
            .enumerate()
            .map(|(i, key)| {
                ToggleItem::new(
                    ("sign-placement", i as u32),
                    self.placement_focus[i].clone(),
                    t(key),
                )
            })
            .collect::<Vec<_>>();
        let level_items = ["signDoc.levelBB", "signDoc.levelBT"]
            .iter()
            .enumerate()
            .map(|(i, key)| {
                ToggleItem::new(
                    ("sign-level", i as u32),
                    self.level_focus[i].clone(),
                    t(key),
                )
            })
            .collect::<Vec<_>>();

        let mut main = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        Button::new("sign-pick", self.pick_focus.clone())
                            .label(t("signDoc.pickPfx"))
                            .size(Size::Sm)
                            .dark(dark)
                            .on_click(move |_, _, cx| {
                                pick_entity.update(cx, |me, cx| me.pick(cx));
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(small))
                            .text_color(rgba(colors.muted))
                            .child(self.pfx_path.clone().unwrap_or_else(|| t("signDoc.noFile"))),
                    ),
            )
            .child(
                TextField::new(
                    "sign-password",
                    t("signDoc.password"),
                    self.password.clone(),
                )
                .dark(dark),
            )
            .child(
                TextField::new("sign-reason", t("signDoc.reason"), self.reason.clone()).dark(dark),
            )
            .child(
                TextField::new(
                    "sign-location",
                    t("signDoc.location"),
                    self.location.clone(),
                )
                .dark(dark),
            )
            .child(
                ToggleGroup::new("sign-placement", t("signDoc.placement"), placement_items)
                    .selected(self.placement)
                    .dark(dark)
                    .on_change(move |i, _, cx| {
                        placement_entity.update(cx, |me, cx| {
                            me.placement = i;
                            cx.notify();
                        });
                    }),
            )
            .child(
                ToggleGroup::new("sign-level", t("signDoc.level"), level_items)
                    .selected(self.level)
                    .dark(dark)
                    .on_change(move |i, _, cx| {
                        level_entity.update(cx, |me, cx| {
                            me.level = i;
                            me.error = None;
                            cx.notify();
                        });
                    }),
            );
        if let Some(message) = self.error.clone() {
            main = main.child(
                div()
                    .text_size(px(small))
                    .text_color(rgba(colors.danger))
                    .child(message),
            );
        }

        let order = vec![
            self.pick_focus.clone(),
            self.password.read(cx).focus_handle(cx),
            self.reason.read(cx).focus_handle(cx),
            self.location.read(cx).focus_handle(cx),
        ]
        .into_iter()
        .chain(self.placement_focus.iter().cloned())
        .chain(self.level_focus.iter().cloned())
        .collect::<Vec<_>>();
        let dialog = TaskDialog::new("sign-dialog", t("sign.doc.title"), dark)
            .icon("icons/file-signature.svg")
            .size(Width::Lg)
            .return_focus(self.return_to.clone())
            .description(t_with(
                "signDoc.description",
                &[("name", &self.ctx.file_name)],
            ))
            .child(main)
            .run_label(t("signDoc.sign"))
            .can_run(self.can_run())
            .tab_order(order);
        wire(dialog, self, cx, Self::run)
    }
}

/// Mở hộp thoại ký. Chỉ `Custom::SignDoc` do module này xử lý.
pub fn open(
    kind: Custom,
    ctx: ProcessContext,
    return_to: FocusHandle,
    window: &mut Window,
    cx: &mut Context<Viewer>,
) -> Option<(AnyView, Subscription)> {
    if kind != Custom::SignDoc {
        return None;
    }
    let tsa_urls = ctx
        .settings
        .as_ref()
        .map(|s| tsa_urls_of(&s.read(cx).value("tsaUrls")))
        .unwrap_or_default();
    custom_dialogs::mount(window, cx, |cx| {
        SignDocDialog::new(ctx, tsa_urls, return_to, cx)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rect_sits_in_the_bottom_right_corner_of_a4() {
        let r = bottom_right_rect(595.0, 842.0);
        assert!((r[2] - 559.0).abs() < 1e-9);
        assert!((r[1] - 36.0).abs() < 1e-9);
        assert!((r[2] - r[0] - BOX_W_PT).abs() < 1e-9);
        assert!((r[3] - r[1] - BOX_H_PT).abs() < 1e-9);
    }

    #[test]
    fn rect_stays_inside_a_tiny_page() {
        let r = bottom_right_rect(100.0, 60.0);
        assert!(r[0] >= 0.0 && r[1] >= 0.0 && r[2] <= 100.0 && r[3] <= 60.0);
        assert!(r[2] > r[0] && r[3] > r[1]);
    }

    #[test]
    fn tsa_urls_skip_blank_and_non_string_entries() {
        let v = json!([" https://tsa.example/ts ", "", 5, "http://b/ts"]);
        assert_eq!(
            tsa_urls_of(&v),
            vec!["https://tsa.example/ts".to_string(), "http://b/ts".into()]
        );
        assert!(tsa_urls_of(&json!(null)).is_empty());
    }

    #[test]
    fn pfx_request_has_level_placement_and_no_blank_fields() {
        let options = SignOptionsDraft {
            level: SignLevel::BB,
            digest: DigestName::Sha256,
            tsa_urls: Vec::new(),
            reason: " Duyệt ".into(),
            location: "  ".into(),
            contact: String::new(),
            certify: CertifyMode::None,
            template: None,
        };
        let placement = ResolvedPlacement {
            page: 1,
            rect: bottom_right_rect(595.0, 842.0),
            field_name: None,
        };
        let signer = SignerChoice::Pfx {
            pfx_path: "C:/a.pfx".into(),
            password: Some("pw".into()),
        };
        let request = build_sign_request(&signer, &options, Some(&placement)).unwrap();
        assert_eq!(request.op_id, "sign.pades");
        assert_eq!(request.params["level"], "B-B");
        assert_eq!(request.params["reason"], "Duyệt");
        assert!(request.params.get("location").is_none());
        assert_eq!(request.params["page"], 1);
        let hidden = build_sign_request(&signer, &options, None).unwrap();
        assert!(hidden.params.get("rect").is_none());
    }

    #[test]
    fn timestamp_level_without_tsa_is_refused() {
        let options = SignOptionsDraft {
            level: SignLevel::BT,
            digest: DigestName::Sha256,
            tsa_urls: Vec::new(),
            reason: String::new(),
            location: String::new(),
            contact: String::new(),
            certify: CertifyMode::None,
            template: None,
        };
        let signer = SignerChoice::Pfx {
            pfx_path: "a.pfx".into(),
            password: None,
        };
        assert_eq!(
            build_sign_request(&signer, &options, None),
            Err(SignRequestError::NeedsTsa)
        );
    }

    #[test]
    fn text_keys_exist_in_both_languages() {
        let keys = [
            "sign.doc.title",
            "signDoc.description",
            "signDoc.pickPfx",
            "signDoc.noFile",
            "signDoc.password",
            "signDoc.reason",
            "signDoc.location",
            "signDoc.placement",
            "signDoc.hidden",
            "signDoc.bottomRight",
            "signDoc.level",
            "signDoc.levelBB",
            "signDoc.levelBT",
            "signDoc.needsTsa",
            "signDoc.noFileError",
            "signDoc.sign",
        ];
        for lang in [chef_ui::i18n::Lang::Vi, chef_ui::i18n::Lang::En] {
            let catalog = chef_ui::i18n::catalog(lang);
            for key in keys {
                assert!(catalog.contains_key(key), "{lang:?}: thiếu {key}");
            }
        }
    }
}
