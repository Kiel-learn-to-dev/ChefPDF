// @generated bởi scripts/gen-native-theme.mjs từ apps/ui/src/app/styles/tokens.css.
// Không sửa tay. Sửa tokens.css rồi chạy: node scripts/gen-native-theme.mjs
#![allow(dead_code)]

/// Màu RGBA, mỗi kênh 0–255.
pub type Rgba = [u8; 4];

/// Token dùng chung cho mọi theme: font, cỡ chữ, khoảng cách, bo góc, kích thước, chuyển động.
pub mod shared {
    pub const FONT_SANS: &str =
        "\"Be Vietnam Pro\", system-ui, -apple-system, \"Segoe UI\", Roboto, sans-serif";
    pub const FONT_MONO: &str =
        "ui-monospace, \"SF Mono\", \"Cascadia Code\", Menlo, Consolas, monospace";
    pub const TEXT_XS: f32 = 11.0;
    pub const TEXT_SM: f32 = 12.0;
    pub const TEXT_MD: f32 = 13.0;
    pub const TEXT_LG: f32 = 15.0;
    pub const TEXT_XL: f32 = 18.0;
    pub const TEXT_2XL: f32 = 24.0;
    pub const TEXT_3XL: f32 = 30.0;
    pub const LEADING_TIGHT: f32 = 1.25;
    pub const LEADING_NORMAL: f32 = 1.5;
    pub const WEIGHT_REGULAR: f32 = 400.0;
    pub const WEIGHT_MEDIUM: f32 = 500.0;
    pub const WEIGHT_SEMIBOLD: f32 = 600.0;
    pub const SPACE_0: f32 = 0.0;
    pub const SPACE_1: f32 = 2.0;
    pub const SPACE_2: f32 = 4.0;
    pub const SPACE_3: f32 = 6.0;
    pub const SPACE_4: f32 = 8.0;
    pub const SPACE_5: f32 = 12.0;
    pub const SPACE_6: f32 = 16.0;
    pub const SPACE_7: f32 = 20.0;
    pub const SPACE_8: f32 = 24.0;
    pub const SPACE_9: f32 = 32.0;
    pub const SPACE_10: f32 = 40.0;
    pub const SPACE_11: f32 = 56.0;
    pub const RADIUS_XS: f32 = 3.0;
    pub const RADIUS_SM: f32 = 6.0;
    pub const RADIUS_MD: f32 = 6.0;
    pub const RADIUS_LG: f32 = 8.0;
    pub const RADIUS_XL: f32 = 10.0;
    pub const RADIUS_FULL: f32 = 999.0;
    pub const CONTROL_H_XS: f32 = 22.0;
    pub const CONTROL_H_SM: f32 = 28.0;
    pub const CONTROL_H: f32 = 32.0;
    pub const CONTROL_H_LG: f32 = 38.0;
    pub const TITLEBAR_H: f32 = 42.0;
    pub const TABSBAR_H: f32 = 38.0;
    pub const TOOLBAR_H: f32 = 46.0;
    pub const STATUSBAR_H: f32 = 28.0;
    pub const SIDEBAR_W: f32 = 216.0;
    pub const PANEL_W: f32 = 272.0;
    pub const EASE: &str = "cubic-bezier(0.2, 0, 0, 1)";
    pub const DUR_FAST: u32 = 100;
    pub const DUR: u32 = 160;
}

/// Màu và bóng theme sáng (`:root`).
pub mod light {
    use super::Rgba;
    pub const C_BG: Rgba = [247, 247, 248, 255];
    pub const C_CANVAS: Rgba = [242, 242, 244, 255];
    pub const C_SURFACE: Rgba = [255, 255, 255, 255];
    pub const C_SURFACE_2: Rgba = [250, 250, 250, 255];
    pub const C_SURFACE_SUNKEN: Rgba = [242, 242, 244, 255];
    pub const C_HOVER: Rgba = [24, 24, 27, 14];
    pub const C_ACTIVE: Rgba = [24, 24, 27, 26];
    pub const C_BORDER: Rgba = [228, 228, 231, 255];
    pub const C_BORDER_STRONG: Rgba = [212, 212, 216, 255];
    pub const C_DIVIDER: Rgba = [236, 236, 239, 255];
    pub const C_TEXT: Rgba = [24, 24, 27, 255];
    pub const C_TEXT_2: Rgba = [82, 82, 91, 255];
    pub const C_TEXT_3: Rgba = [113, 113, 122, 255];
    pub const C_TEXT_DISABLED: Rgba = [161, 161, 170, 255];
    pub const C_TEXT_ON_ACCENT: Rgba = [255, 255, 255, 255];
    pub const C_ACCENT: Rgba = [225, 29, 46, 255];
    pub const C_INVERSE_BG: Rgba = [24, 24, 27, 255];
    pub const C_INVERSE_TEXT: Rgba = [244, 244, 245, 255];
    pub const C_ACCENT_HOVER: Rgba = [200, 20, 36, 255];
    pub const C_ACCENT_ACTIVE: Rgba = [168, 15, 29, 255];
    pub const C_ACCENT_SOFT: Rgba = [254, 242, 242, 255];
    pub const C_ACCENT_SOFT_2: Rgba = [254, 226, 226, 255];
    pub const C_ACCENT_TEXT: Rgba = [190, 18, 34, 255];
    pub const C_BRAND: Rgba = [225, 29, 46, 255];
    pub const C_SUCCESS: Rgba = [31, 157, 97, 255];
    pub const C_SUCCESS_SOFT: Rgba = [227, 245, 236, 255];
    pub const C_WARNING: Rgba = [183, 121, 31, 255];
    pub const C_WARNING_SOFT: Rgba = [253, 243, 225, 255];
    pub const C_DANGER: Rgba = [217, 61, 61, 255];
    pub const C_DANGER_HOVER: Rgba = [197, 48, 48, 255];
    pub const C_DANGER_SOFT: Rgba = [253, 234, 234, 255];
    pub const C_FOCUS: Rgba = [225, 29, 46, 89];
    pub const C_OVERLAY: Rgba = [16, 22, 34, 97];
    pub const C_HIGHLIGHT: Rgba = [255, 196, 0, 107];
    pub const C_HIGHLIGHT_SELECTED: Rgba = [255, 128, 0, 140];
    pub const C_PAGE_SHADOW: &str =
        "0 1px 2px rgba(16, 24, 40, 0.1), 0 2px 8px rgba(16, 24, 40, 0.08)";
    pub const SHADOW_XS: &str = "0 1px 1px rgba(16, 24, 40, 0.05)";
    pub const SHADOW_SM: &str =
        "0 1px 2px rgba(16, 24, 40, 0.06), 0 1px 3px rgba(16, 24, 40, 0.06)";
    pub const SHADOW_MD: &str =
        "0 4px 12px rgba(16, 24, 40, 0.09), 0 1px 3px rgba(16, 24, 40, 0.06)";
    pub const SHADOW_LG: &str =
        "0 16px 40px rgba(16, 24, 40, 0.16), 0 2px 8px rgba(16, 24, 40, 0.08)";
    pub const FOCUS_RING: &str = "0 0 0 2px #ffffff, 0 0 0 4px rgba(225, 29, 46, 0.35)";
}

/// Màu và bóng theme tối (`:root[data-theme='dark']`, các token không ghi đè lấy từ sáng).
pub mod dark {
    use super::Rgba;
    pub const C_BG: Rgba = [232, 233, 236, 255];
    pub const C_CANVAS: Rgba = [220, 221, 226, 255];
    pub const C_SURFACE: Rgba = [241, 242, 244, 255];
    pub const C_SURFACE_2: Rgba = [230, 231, 235, 255];
    pub const C_SURFACE_SUNKEN: Rgba = [216, 218, 222, 255];
    pub const C_HOVER: Rgba = [24, 24, 27, 15];
    pub const C_ACTIVE: Rgba = [24, 24, 27, 28];
    pub const C_BORDER: Rgba = [202, 205, 212, 255];
    pub const C_BORDER_STRONG: Rgba = [180, 184, 194, 255];
    pub const C_DIVIDER: Rgba = [210, 213, 220, 255];
    pub const C_TEXT: Rgba = [24, 24, 27, 255];
    pub const C_TEXT_2: Rgba = [75, 80, 92, 255];
    pub const C_TEXT_3: Rgba = [107, 114, 128, 255];
    pub const C_TEXT_DISABLED: Rgba = [156, 163, 175, 255];
    pub const C_TEXT_ON_ACCENT: Rgba = [255, 255, 255, 255];
    pub const C_ACCENT: Rgba = [217, 27, 43, 255];
    pub const C_INVERSE_BG: Rgba = [24, 24, 27, 255];
    pub const C_INVERSE_TEXT: Rgba = [244, 244, 245, 255];
    pub const C_ACCENT_HOVER: Rgba = [190, 20, 34, 255];
    pub const C_ACCENT_ACTIVE: Rgba = [159, 16, 28, 255];
    pub const C_ACCENT_SOFT: Rgba = [225, 29, 46, 26];
    pub const C_ACCENT_SOFT_2: Rgba = [225, 29, 46, 46];
    pub const C_ACCENT_TEXT: Rgba = [184, 20, 34, 255];
    pub const C_BRAND: Rgba = [225, 29, 46, 255];
    pub const C_SUCCESS: Rgba = [27, 138, 85, 255];
    pub const C_SUCCESS_SOFT: Rgba = [27, 138, 85, 31];
    pub const C_WARNING: Rgba = [166, 106, 22, 255];
    pub const C_WARNING_SOFT: Rgba = [166, 106, 22, 31];
    pub const C_DANGER: Rgba = [200, 30, 30, 255];
    pub const C_DANGER_HOVER: Rgba = [176, 24, 24, 255];
    pub const C_DANGER_SOFT: Rgba = [200, 30, 30, 31];
    pub const C_FOCUS: Rgba = [225, 29, 46, 97];
    pub const C_OVERLAY: Rgba = [16, 22, 34, 82];
    pub const C_HIGHLIGHT: Rgba = [255, 196, 0, 107];
    pub const C_HIGHLIGHT_SELECTED: Rgba = [255, 128, 0, 140];
    pub const C_PAGE_SHADOW: &str =
        "0 1px 2px rgba(16, 24, 40, 0.1), 0 2px 8px rgba(16, 24, 40, 0.08)";
    pub const SHADOW_XS: &str = "0 1px 1px rgba(16, 24, 40, 0.05)";
    pub const SHADOW_SM: &str =
        "0 1px 2px rgba(16, 24, 40, 0.07), 0 1px 3px rgba(16, 24, 40, 0.06)";
    pub const SHADOW_MD: &str =
        "0 4px 12px rgba(16, 24, 40, 0.10), 0 1px 3px rgba(16, 24, 40, 0.07)";
    pub const SHADOW_LG: &str =
        "0 16px 40px rgba(16, 24, 40, 0.16), 0 2px 8px rgba(16, 24, 40, 0.08)";
    pub const FOCUS_RING: &str = "0 0 0 2px #f1f2f4, 0 0 0 4px rgba(225, 29, 46, 0.38)";
}
