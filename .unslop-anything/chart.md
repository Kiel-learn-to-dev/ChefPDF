# Chart — Chef PDF (Native Windows, Rust + GPUI)

- **Stack & Platforms:** Windows desktop app, Rust + GPUI (`apps/native/crates/*`), shared tokens (`apps/ui/src/app/styles/tokens.css` → `node scripts/gen-native-theme.mjs` → `apps/native/crates/chef-theme/src/generated.rs`).
- **Style:** `monochrome` (adopted 2026-12-09, supersedes D72).
- **Brand & Direction:**
  - **Product:** Windows desktop PDF workstation for reading, searching, merging, splitting, compressing, signing, stamping, and running workflows.
  - **Use:** All-day desktop mouse + keyboard workflow; tabs integrated into the Windows titlebar, unified 28 px toolbar controls & 32 px dialog controls (`TextField`, `Select`, `ToggleGroup`, `Button`), crisp hairlines, flat zero-animation buttons & instant dialog opening for minimal render/RAM overhead.
  - **Character:** Crisp, minimalist Light & soft Gray workstation (no dark mode) — crisp red `#e11d2e` brand/primary accent (caret, selection, focus borders, active/primary actions), 11-control toolbar (secondary tools in `viewer-more`), symmetrical 3×2 Start grid, clean 20 px-aligned dialog rails without AI-slop icon badges or redundant workflow/danger buttons.
  - **Bright spot:** The PDF page canvas is the visual center; crisp red `#e11d2e` (`#d91b2b` on Gray) is reserved for logo, primary action, caret/selection, and active/selected/focus states.
  - **Signature:** Thin `#e11d2e` active indicator + integrated titlebar tab strip + uniform 32 px dialog grid + tabular numerals (`tabular-nums`) for page numbers and zoom.
  - **Typeface:** Be Vietnam Pro (`apps/native/assets/fonts/BeVietnamPro-*.ttf`).
  - **Icons:** 153 embedded Lucide SVGs (`apps/native/assets/icons/`).
- **Top Tasks:**
  1. Open, read, zoom, and search PDFs.
  2. Merge, split, convert to scan, sign, stamp, and compress PDFs from Start or Viewer.
  3. Annotate, fill forms, and run drop workflows.
- **Keep:**
  - Be Vietnam Pro typography and readable sizing at DPR 1.75.
  - Flat 1 px accent focus borders and zero-animation interactions across buttons, inputs, selects, toggles, and dialogs.
  - Light and neutral Gray themes keeping PDF pages crisp with dedicated night-read toggle.
  - Single primary CTA in Start header with balanced 3×2 tool grid.
  - Streamlined dialog footers (Cancel Ghost + Primary action, with 20 px header/body/footer rail alignment).
- **Accepted (Waivers):**
  - Windows native window frame (2026-12-09, platform convention).
  - Monochrome single-accent palette tell (`tells.md` §6) — crisp red `#e11d2e` is the single accent plus semantic status colors (2026-12-09).
- **Visits:** On
