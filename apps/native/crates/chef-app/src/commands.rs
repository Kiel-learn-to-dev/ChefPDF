//! Command registry and diacritic-insensitive ranking (R2.18).

use chef_pdf::search::fold_query;

use gpui::{Action, App, KeyBinding, actions};

actions!(native_commands, [OpenPalette, PaletteNext, PalettePrevious]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-k", OpenPalette, Some("Viewer")),
        KeyBinding::new("ctrl-k", OpenPalette, Some("TextInput")),
        // Vertical navigation is handled only by the command host while the palette is open.
        KeyBinding::new("up", PalettePrevious, Some("TextInput")),
        KeyBinding::new("down", PaletteNext, Some("TextInput")),
    ]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandAction {
    OpenPdf,
    Find,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ZoomFitPage,
    RotateViewLeft,
    RotateViewRight,
    RotatePage,
    RotatePageLeft,
    DeletePages,
    DuplicatePages,
    ExtractPages,
    InsertBlankBefore,
    InsertBlankAfter,
    InsertPagesFromFile,
    ReplaceSelectedPages,
    MergeFiles,
    SplitFile,
    CropResizePages,
    RemoveBlankPages,
    GridSplitPages,
    SmartSplitFile,
    /// Hộp thoại sinh từ schema, chỉ số trong `op_dialog::OPS`.
    Op(usize),
    /// Như `Op` nhưng đặt sẵn một trường: (chỉ số trong `op_dialog::OPS`, tên trường, giá trị chữ). Lệnh một chạm,
    /// ví dụ "Số trang theo Nghị định 30" mở Đánh số trang với `preset` đã chọn nd30.
    OpWith(usize, &'static str, &'static str),
    /// Hộp thoại danh sách chọn, chỉ số trong `picker::PICKERS`.
    Picker(usize),
    /// Hộp thoại viết tay, chỉ số trong `custom_dialogs::CUSTOM`.
    Custom(usize),
    SelectAllPages,
    InvertPageSelection,
    SelectOddPages,
    SelectEvenPages,
    Undo,
    Redo,
    Save,
    Print,
    Settings,
    EditBookmarks,
    OpenForms,
    AddFormField,
    /// Bật hoặc tắt chế độ Sửa chữ (R7.01).
    ToggleTextEdit,
    /// Bật chế độ Sửa chữ với công cụ Thêm văn bản (D66).
    AddText,
    FlattenForms,
    Unavailable,
    ViewContinuous,
    ViewTwoPage,
    ViewBook,
    ViewSlideshow,
    ToggleSplitView,
}

impl CommandAction {
    pub fn gpui_action(self) -> Option<Box<dyn Action>> {
        use crate::viewer as v;
        Some(match self {
            Self::OpenPdf => Box::new(v::OpenFile),
            Self::Find => Box::new(v::FocusSearch),
            Self::ZoomIn => Box::new(v::ZoomIn),
            Self::ZoomOut => Box::new(v::ZoomOut),
            Self::ZoomReset => Box::new(v::ZoomReset),
            Self::ZoomFitPage => Box::new(v::ZoomFitPage),
            Self::RotateViewLeft => Box::new(v::RotateViewLeft),
            Self::RotateViewRight => Box::new(v::RotateViewRight),
            Self::RotatePage => Box::new(v::RotatePage),
            Self::RotatePageLeft => Box::new(v::RotatePageLeft),
            Self::DeletePages => Box::new(v::DeletePages),
            Self::DuplicatePages => Box::new(v::DuplicatePages),
            Self::ExtractPages => Box::new(v::ExtractPages),
            Self::InsertBlankBefore => Box::new(v::InsertBlankBefore),
            Self::InsertBlankAfter => Box::new(v::InsertBlankAfter),
            Self::InsertPagesFromFile => Box::new(v::InsertPagesFromFile),
            Self::ReplaceSelectedPages => Box::new(v::ReplaceSelectedPages),
            Self::MergeFiles => Box::new(v::OpenMerge),
            Self::SplitFile => Box::new(v::OpenSplit),
            Self::CropResizePages => Box::new(v::OpenCropResize),
            Self::RemoveBlankPages => Box::new(v::OpenRemoveBlank),
            Self::GridSplitPages => Box::new(v::OpenGridSplit),
            Self::SmartSplitFile => Box::new(v::OpenSmartSplit),
            Self::Op(_) | Self::OpWith(..) => Box::new(v::OpenOpDialog),
            Self::Picker(_) => Box::new(v::OpenPickerDialog),
            Self::Custom(_) => Box::new(v::OpenCustomDialog),
            Self::SelectAllPages => Box::new(v::SelectAllPages),
            Self::InvertPageSelection => Box::new(v::InvertPageSelection),
            Self::SelectOddPages => Box::new(v::SelectOddPages),
            Self::SelectEvenPages => Box::new(v::SelectEvenPages),
            Self::Undo => Box::new(v::UndoEdit),
            Self::Redo => Box::new(v::RedoEdit),
            Self::Save => Box::new(v::SaveEdit),
            Self::Print => Box::new(v::PrintDocument),
            Self::Settings => Box::new(v::OpenSettings),
            Self::EditBookmarks => Box::new(v::EditBookmarks),
            Self::OpenForms => Box::new(v::OpenForms),
            Self::AddFormField => Box::new(v::AddFormField),
            Self::ToggleTextEdit => Box::new(v::ToggleTextEdit),
            Self::AddText => Box::new(v::AddText),
            Self::FlattenForms => Box::new(v::FlattenForms),
            Self::ViewContinuous => Box::new(v::SetContinuous),
            Self::ViewTwoPage => Box::new(v::SetTwoPage),
            Self::ViewBook => Box::new(v::SetBook),
            Self::ViewSlideshow => Box::new(v::SetSlideshow),
            Self::ToggleSplitView => Box::new(crate::tabs_host::ToggleSplitView),
            Self::Unavailable => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub id: String,
    pub title: String,
    pub keywords: Vec<String>,
    pub group: String,
    pub action: CommandAction,
}

impl Command {
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        group: impl Into<String>,
        action: CommandAction,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            keywords: Vec::new(),
            group: group.into(),
            action,
        }
    }

    pub fn keywords(mut self, keywords: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.keywords = keywords.into_iter().map(Into::into).collect();
        self
    }

    pub fn is_available(&self) -> bool {
        self.action != CommandAction::Unavailable
    }
}

#[derive(Default, Debug)]
pub struct CommandRegistry {
    commands: Vec<Command>,
}

impl CommandRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one command. IDs are unique; a later registration replaces the earlier entry in
    /// place, so milestones can override metadata without changing palette order.
    pub fn register(&mut self, command: Command) {
        if let Some(existing) = self.commands.iter_mut().find(|item| item.id == command.id) {
            *existing = command;
        } else {
            self.commands.push(command);
        }
    }

    pub fn all(&self) -> &[Command] {
        &self.commands
    }

    /// Search titles and keywords using the same Unicode folding as PDF text search (R2.23).
    /// Results are ranked by exact title, title prefix, token prefix, then substring. Equal scores
    /// retain registration order, and disabled commands remain discoverable.
    pub fn search(&self, query: &str) -> Vec<&Command> {
        let needle = normalized(query);
        let mut ranked: Vec<(usize, u32, &Command)> = self
            .commands
            .iter()
            .enumerate()
            .filter_map(|(index, command)| {
                score(&needle, command).map(|score| (index, score, command))
            })
            .collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked.into_iter().map(|(_, _, command)| command).collect()
    }
}

fn normalized(text: &str) -> String {
    fold_query(text).into_iter().collect()
}

fn score(query: &str, command: &Command) -> Option<u32> {
    if query.is_empty() {
        return Some(0);
    }
    let title = normalized(&command.title);
    let keywords: Vec<String> = command
        .keywords
        .iter()
        .map(|word| normalized(word))
        .collect();
    if query == title {
        return Some(1000);
    }
    if title.starts_with(query) {
        return Some(900_u32.saturating_sub(title.len() as u32));
    }
    let tokens: Vec<&str> = query.split_whitespace().collect();
    let words: Vec<&str> = title.split_whitespace().collect();
    if tokens
        .iter()
        .all(|token| words.iter().any(|word| word.starts_with(token)))
    {
        return Some(800_u32.saturating_sub((title.len() as u32).min(49)));
    }
    // Gõ đúng nguyên cụm từ khóa ("anh sang pdf") thì lệnh đó hơn lệnh chỉ trùng từng từ ("pdf sang anh").
    if keywords
        .iter()
        .any(|keyword| keyword == query || keyword.starts_with(query))
    {
        return Some(780_u32.saturating_sub((title.len() as u32).min(49)));
    }
    if tokens.iter().all(|token| {
        words.iter().any(|word| word.starts_with(token))
            || keywords.iter().any(|keyword| {
                keyword
                    .split_whitespace()
                    .any(|word| word.starts_with(token))
            })
    }) {
        return Some(750_u32.saturating_sub((title.len() as u32).min(49)));
    }
    if title.contains(query) {
        return Some(700);
    }
    if keywords.iter().any(|keyword| keyword.contains(query)) {
        return Some(600);
    }
    if tokens.iter().all(|token| {
        title.contains(token) || keywords.iter().any(|keyword| keyword.contains(token))
    }) {
        return Some(500);
    }
    None
}

/// Registry of implemented viewer actions plus discoverable commands that remain unavailable.
pub fn viewer_commands(t: impl Fn(&str) -> String) -> CommandRegistry {
    use CommandAction as A;
    let mut commands = CommandRegistry::new();
    for command in [
        Command::new(
            "bookmarks.edit",
            t("bookmarks.edit"),
            t("palette.group.pages"),
            A::EditBookmarks,
        )
        .keywords(["bookmarks", "outline", "muc luc", "dau trang"]),
        Command::new(
            "edit.textEdit",
            t("textEdit.cmd"),
            t("palette.group.edit"),
            A::ToggleTextEdit,
        )
        .keywords([
            "sua chu",
            "sua dong",
            "doi chu",
            "sua van ban",
            "font",
            "text",
            "edit text",
            "doan",
            "paragraph",
            "sua doan",
            "xuong dong",
            "them chu",
            "hop chu",
            "che do sua",
            "che do xem",
        ]),
        Command::new(
            "edit.addText",
            t("overlay.cmd.addText"),
            t("palette.group.edit"),
            A::AddText,
        )
        .keywords(["text", "chu", "them chu", "hop chu", "them van ban"]),
        Command::new(
            "forms.open",
            t("forms.title"),
            t("palette.group.edit"),
            A::OpenForms,
        )
        .keywords(["form", "bieu mau", "dien form", "fields", "acroform"]),
        Command::new(
            "forms.addField",
            t("forms.addField"),
            t("palette.group.edit"),
            A::AddFormField,
        )
        .keywords([
            "form",
            "add field",
            "them truong",
            "tao form",
            "field",
            "acroform",
        ]),
        Command::new(
            "forms.flatten",
            t("forms.flatten"),
            t("palette.group.edit"),
            A::FlattenForms,
        )
        .keywords([
            "form",
            "flatten",
            "lam phang",
            "bieu mau",
            "co dinh",
            "acroform",
        ]),
        Command::new(
            "file.open",
            t("commands.openPdf"),
            t("palette.group.file"),
            A::OpenPdf,
        )
        .keywords(["open", "mo pdf", "tep"]),
        Command::new(
            "viewer.find",
            t("commands.find"),
            t("palette.group.view"),
            A::Find,
        )
        .keywords(["search", "tim", "tim trong tai lieu"]),
        Command::new(
            "viewer.mode.continuous",
            t("viewer.modeContinuous"),
            t("palette.group.view"),
            A::ViewContinuous,
        )
        .keywords(["single page", "lien tuc"]),
        Command::new(
            "viewer.mode.twoPage",
            t("viewer.modeTwoPage"),
            t("palette.group.view"),
            A::ViewTwoPage,
        )
        .keywords(["two page", "hai trang"]),
        Command::new(
            "viewer.mode.book",
            t("viewer.modeBook"),
            t("palette.group.view"),
            A::ViewBook,
        )
        .keywords(["book", "sach"]),
        Command::new(
            "viewer.mode.slideshow",
            t("viewer.modeSlideshow"),
            t("palette.group.view"),
            A::ViewSlideshow,
        )
        .keywords(["presentation", "trinh chieu"]),
        Command::new(
            "viewer.split",
            t("viewer.split"),
            t("palette.group.view"),
            A::ToggleSplitView,
        )
        .keywords(["split", "compare", "song song", "chia doi", "hai file"]),
        Command::new(
            "viewer.zoomIn",
            t("commands.zoomIn"),
            t("palette.group.view"),
            A::ZoomIn,
        )
        .keywords(["zoom in", "zoom", "phong to"]),
        Command::new(
            "viewer.zoomOut",
            t("commands.zoomOut"),
            t("palette.group.view"),
            A::ZoomOut,
        )
        .keywords(["zoom", "thu nho"]),
        Command::new(
            "viewer.zoomReset",
            t("commands.zoomReset"),
            t("palette.group.view"),
            A::ZoomReset,
        )
        .keywords(["zoom", "vua khung"]),
        Command::new(
            "viewer.zoomFitPage",
            t("commands.zoomFitPage"),
            t("palette.group.view"),
            A::ZoomFitPage,
        )
        .keywords(["fit page", "vua trang"]),
        Command::new(
            "viewer.rotateViewLeft",
            t("commands.rotateViewLeft"),
            t("palette.group.view"),
            A::RotateViewLeft,
        )
        .keywords(["rotate view left", "xoay khung trai"]),
        Command::new(
            "viewer.rotateViewRight",
            t("commands.rotateViewRight"),
            t("palette.group.view"),
            A::RotateViewRight,
        )
        .keywords(["rotate view right", "xoay khung phai"]),
        Command::new(
            "viewer.rotate",
            t("commands.rotatePage"),
            t("palette.group.pages"),
            A::RotatePage,
        )
        .keywords(["rotate", "xoay trang"]),
        Command::new(
            "pages.rotateLeft",
            t("pages.rotateLeft"),
            t("palette.group.pages"),
            A::RotatePageLeft,
        )
        .keywords(["rotate left", "xoay trai"]),
        Command::new(
            "pages.delete",
            t("pages.delete"),
            t("palette.group.pages"),
            A::DeletePages,
        )
        .keywords(["delete", "xoa trang"]),
        Command::new(
            "pages.duplicate",
            t("pages.duplicate"),
            t("palette.group.pages"),
            A::DuplicatePages,
        )
        .keywords(["duplicate", "nhan ban"]),
        Command::new(
            "pages.extract",
            t("pages.extract"),
            t("palette.group.pages"),
            A::ExtractPages,
        )
        .keywords(["extract", "trich trang"]),
        Command::new(
            "pages.insertBlankBefore",
            t("pages.insertBlankBefore"),
            t("palette.group.pages"),
            A::InsertBlankBefore,
        )
        .keywords(["insert blank page", "chen trang trang truoc"]),
        Command::new(
            "pages.insertBlankAfter",
            t("pages.insertBlankAfter"),
            t("palette.group.pages"),
            A::InsertBlankAfter,
        )
        .keywords(["insert blank page", "chen trang trang sau"]),
        Command::new(
            "pages.insertFromFile",
            t("pages.insertFromFile"),
            t("palette.group.pages"),
            A::InsertPagesFromFile,
        )
        .keywords(["insert from pdf", "chen trang tu pdf"]),
        Command::new(
            "pages.replace",
            t("pageTools.cmd.replace"),
            t("palette.group.pages"),
            A::ReplaceSelectedPages,
        )
        .keywords(["replace page", "thay trang"]),
        Command::new(
            "file.merge",
            t("cmd.merge"),
            t("palette.group.file"),
            A::MergeFiles,
        )
        .keywords(["merge", "combine", "ghep file", "gop pdf"]),
        Command::new(
            "file.split",
            t("cmd.split"),
            t("palette.group.file"),
            A::SplitFile,
        )
        .keywords(["split", "tach file", "tach pdf"]),
        Command::new(
            "file.smartSplit",
            t("pageTools.cmd.smartSplit"),
            t("palette.group.file"),
            A::SmartSplitFile,
        )
        .keywords(["smart split", "tach thong minh", "trang trang phan cach"]),
        Command::new(
            "pages.cropResize",
            t("pageTools.cmd.cropResize"),
            t("palette.group.pages"),
            A::CropResizePages,
        )
        .keywords(["crop", "resize", "cat le", "doi kho", "a4", "letter"]),
        Command::new(
            "pages.removeBlank",
            t("pageTools.cmd.blank"),
            t("palette.group.pages"),
            A::RemoveBlankPages,
        )
        .keywords(["blank pages", "remove blank", "xoa trang trang"]),
        Command::new(
            "pages.gridSplit",
            t("pageTools.cmd.gridSplit"),
            t("palette.group.pages"),
            A::GridSplitPages,
        )
        .keywords(["split page", "chia doi trang", "chia trang", "a3"]),
        Command::new(
            "pages.selectAll",
            t("pageMenu.selectAll"),
            t("palette.group.pages"),
            A::SelectAllPages,
        )
        .keywords(["select all", "chon tat ca"]),
        Command::new(
            "pages.invertSelection",
            t("pageMenu.invertSelection"),
            t("palette.group.pages"),
            A::InvertPageSelection,
        )
        .keywords(["invert", "dao chon"]),
        Command::new(
            "pages.selectOdd",
            t("pageMenu.selectOdd"),
            t("palette.group.pages"),
            A::SelectOddPages,
        )
        .keywords(["odd", "trang le"]),
        Command::new(
            "pages.selectEven",
            t("pageMenu.selectEven"),
            t("palette.group.pages"),
            A::SelectEvenPages,
        )
        .keywords(["even", "trang chan"]),
        Command::new(
            "edit.undo",
            t("commands.undo"),
            t("palette.group.edit"),
            A::Undo,
        )
        .keywords(["ctrl z", "hoan tac"]),
        Command::new(
            "edit.redo",
            t("commands.redo"),
            t("palette.group.edit"),
            A::Redo,
        )
        .keywords(["ctrl y", "lam lai"]),
        Command::new(
            "file.save",
            t("commands.save"),
            t("palette.group.file"),
            A::Save,
        )
        .keywords(["ctrl s", "luu"]),
        Command::new(
            "file.print",
            t("commands.print"),
            t("palette.group.file"),
            A::Print,
        )
        .keywords(["ctrl p", "in", "print", "may in"]),
        Command::new(
            "app.settings",
            t("commands.settings"),
            t("palette.group.app"),
            A::Settings,
        )
        .keywords(["preferences", "cai dat"]),
        Command::new(
            "sign.document",
            t("commands.sign"),
            t("palette.group.soon"),
            A::Unavailable,
        )
        .keywords(["ky so", "sign pdf", "token"]),
    ] {
        commands.register(command);
    }
    // Lệnh một chạm: Đánh số trang với mẫu Nghị định 30/2020/NĐ-CP chọn sẵn (R5.35).
    if let Some(index) = crate::op_dialog::OPS
        .iter()
        .position(|spec| spec.id == "overlay.pageNumbers")
    {
        commands.register(
            Command::new(
                "pages.decree30",
                t("commands.decree30"),
                t("palette.group.pages"),
                A::OpWith(index, "preset", "nd30"),
            )
            .keywords(["nghi dinh", "nghi dinh 30", "page number", "so trang"]),
        );
    }
    for (index, spec) in crate::op_dialog::OPS.iter().enumerate() {
        commands.register(
            Command::new(
                spec.id,
                t(&spec.title_key()),
                t(&format!("palette.group.{}", spec.group)),
                A::Op(index),
            )
            .keywords(spec.keywords.iter().copied()),
        );
    }
    for (index, spec) in crate::custom_dialogs::CUSTOM.iter().enumerate() {
        if !spec.command {
            continue;
        }
        commands.register(
            Command::new(
                spec.id,
                t(spec.title_key),
                t(&format!("palette.group.{}", spec.group)),
                A::Custom(index),
            )
            .keywords(spec.keywords.iter().copied()),
        );
    }
    for (index, spec) in crate::picker::PICKERS.iter().enumerate() {
        commands.register(
            Command::new(
                format!("picker.{}", spec.id),
                t(&spec.title_key()),
                t(&format!("palette.group.{}", spec.group)),
                A::Picker(index),
            )
            .keywords(spec.keywords.iter().copied()),
        );
    }
    commands
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_schema_dialog_has_a_searchable_command() {
        let registry = viewer_commands(|key| key.to_string());
        for (index, spec) in crate::op_dialog::OPS.iter().enumerate() {
            let found = registry
                .all()
                .iter()
                .find(|c| c.id == spec.id)
                .unwrap_or_else(|| panic!("thiếu lệnh {}", spec.id));
            assert_eq!(found.action, CommandAction::Op(index));
            assert!(found.is_available());
        }
    }

    #[test]
    fn decree30_is_a_one_touch_command_that_preselects_the_preset_in_page_numbers() {
        let registry = viewer_commands(|key| key.to_string());
        let command = registry
            .all()
            .iter()
            .find(|c| c.id == "pages.decree30")
            .expect("lệnh Nghị định 30");
        let index = crate::op_dialog::OPS
            .iter()
            .position(|s| s.id == "overlay.pageNumbers")
            .expect("Đánh số trang là hộp thoại sinh từ schema");
        assert_eq!(
            command.action,
            CommandAction::OpWith(index, "preset", "nd30")
        );
        assert!(command.is_available(), "lệnh không còn nằm ở nhóm 'sắp có'");
        assert_eq!(command.group, "palette.group.pages");
        // Trường và giá trị phải có thật trong hộp thoại, nếu không lệnh mở ra hộp thoại trống.
        let spec = &crate::op_dialog::OPS[index];
        assert!(spec.choice_fields().contains(&("preset", &["nd30"][..])));
    }

    fn commands() -> CommandRegistry {
        let mut registry = CommandRegistry::new();
        registry.register(Command::new(
            "sign",
            "Ký số",
            "tools",
            CommandAction::Unavailable,
        ));
        registry.register(Command::new(
            "decree30",
            "Số trang theo Nghị định 30",
            "pages",
            CommandAction::Unavailable,
        ));
        registry
    }

    #[test]
    fn searches_vietnamese_titles_without_diacritics() {
        let registry = commands();
        assert_eq!(registry.search("ky so")[0].id, "sign");
        assert_eq!(registry.search("nghi dinh")[0].id, "decree30");
    }

    #[test]
    fn exact_keyword_phrase_beats_word_by_word_matches() {
        let mut registry = CommandRegistry::new();
        registry.register(
            Command::new("p2i", "PDF → ảnh", "file", CommandAction::Unavailable)
                .keywords(["pdf to image", "pdf sang anh"]),
        );
        registry.register(
            Command::new("i2p", "Ảnh → PDF", "file", CommandAction::Unavailable)
                .keywords(["image to pdf", "anh sang pdf"]),
        );
        for query in ["image to pdf", "anh sang pdf"] {
            assert_eq!(registry.search(query)[0].id, "i2p", "{query}");
        }
        for query in ["pdf to image", "pdf sang anh"] {
            assert_eq!(registry.search(query)[0].id, "p2i", "{query}");
        }
    }

    #[test]
    fn viewer_registry_includes_searchable_signature_and_decree_commands() {
        let registry = viewer_commands(|key| match key {
            "commands.sign" => "Ký số".into(),
            "commands.decree30" => "Số trang theo Nghị định 30".into(),
            _ => key.into(),
        });
        assert_eq!(registry.search("ky so")[0].id, "sign.document");
        assert_eq!(registry.search("nghi dinh")[0].id, "pages.decree30");
        assert!(!registry.search("ky so")[0].is_available());
    }

    #[test]
    fn registration_exposes_new_commands_and_replaces_duplicate_ids() {
        let mut registry = commands();
        registry.register(Command::new(
            "tools.scan",
            "Chuyển thành bản scan",
            "tools",
            CommandAction::Unavailable,
        ));
        assert_eq!(registry.all().len(), 3);
        assert_eq!(registry.search("ban scan")[0].id, "tools.scan");
        registry.register(Command::new(
            "sign",
            "Ký tài liệu",
            "tools",
            CommandAction::Unavailable,
        ));
        assert_eq!(registry.all().len(), 3);
        assert_eq!(registry.search("ky tai lieu")[0].title, "Ký tài liệu");
    }

    #[test]
    fn ranks_exact_and_prefix_matches_ahead_of_substrings() {
        let mut registry = CommandRegistry::new();
        registry.register(Command::new(
            "prefix",
            "File gần đây",
            "file",
            CommandAction::Unavailable,
        ));
        registry.register(Command::new(
            "inside",
            "Ghép file",
            "file",
            CommandAction::Unavailable,
        ));
        assert_eq!(
            registry
                .search("file")
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["prefix", "inside"]
        );
    }

    #[test]
    fn viewer_registry_includes_available_side_by_side_split_command() {
        let registry = viewer_commands(|key| match key {
            "viewer.split" => "Xem song song".into(),
            _ => key.into(),
        });
        let results = registry.search("song song");
        assert_eq!(results[0].id, "viewer.split");
        assert!(results[0].is_available());
    }

    #[test]
    fn viewer_registry_includes_available_forms_command() {
        let registry = viewer_commands(|key| match key {
            "forms.title" => "Biểu mẫu PDF".into(),
            _ => key.into(),
        });
        let results = registry.search("bieu mau");
        assert_eq!(results[0].id, "forms.open");
        assert!(results[0].is_available());
    }

    #[test]
    fn viewer_registry_includes_available_add_form_field_command() {
        let registry = viewer_commands(|key| match key {
            "forms.addField" => "Thêm trường".into(),
            _ => key.into(),
        });
        let results = registry.search("them truong");
        assert_eq!(results[0].id, "forms.addField");
        assert!(results[0].is_available());
    }

    #[test]
    fn viewer_registry_includes_available_flatten_forms_command() {
        let registry = viewer_commands(|key| match key {
            "forms.flatten" => "Làm phẳng biểu mẫu".into(),
            _ => key.into(),
        });
        let results = registry.search("lam phang bieu mau");
        assert_eq!(results[0].id, "forms.flatten");
        assert!(results[0].is_available());
    }

    #[test]
    fn viewer_registry_includes_text_edit_mode_commands() {
        let registry = viewer_commands(|key| match key {
            "textEdit.cmd" => "Sửa chữ".into(),
            "overlay.cmd.addText" => "Thêm chữ".into(),
            _ => key.into(),
        });
        let results = registry.search("sua chu");
        assert_eq!(results[0].id, "edit.textEdit");
        assert_eq!(results[0].action, CommandAction::ToggleTextEdit);
        assert!(results[0].is_available());
        let results = registry.search("them chu");
        assert_eq!(results[0].id, "edit.addText");
        assert_eq!(results[0].action, CommandAction::AddText);
        assert!(CommandAction::ToggleTextEdit.gpui_action().is_some());
        assert!(CommandAction::AddText.gpui_action().is_some());
    }

    #[test]
    fn title_token_prefix_outranks_shorter_keyword_only_match() {
        let registry = viewer_commands(|key| match key {
            "commands.decree30" => "Số trang theo Nghị định 30".into(),
            "opDialog.overlay_pageNumbers.title" => "Đánh số trang".into(),
            _ => key.into(),
        });
        let results = registry.search("nghi dinh");
        assert_eq!(results[0].id, "pages.decree30");
        assert!(results.iter().any(|c| c.id == "overlay.pageNumbers"));
    }
}
