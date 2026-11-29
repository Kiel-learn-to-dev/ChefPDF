/**
 * Ảnh tham chiếu đọc ban đêm của bản Electron 1.3.0 cho R2.28 (TASKS_RUST).
 *
 * Mở PDF sáu mảng màu (tạo ngoài repo), chụp trang 1 ở 150% với DPR 1 và sRGB.
 * Mỗi PDF point chiếm đúng 2 pixel, để cạnh mảng màu không phụ thuộc resample.
 * Ảnh PNG ghi NGOÀI repo (R228_OUT, mặc định trong LOCALAPPDATA/ChefPDF/visual-refs/r228). Không ghi vào repo.
 *
 * Chạy (cần UI và bản desktop đã build từ mã hiện tại):
 *   R228_SWATCH_PDF=<đường dẫn swatches.pdf> pnpm --filter @chef/e2e exec playwright test native-night-ref
 */
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { expect, test } from '@playwright/test';
import { launchApp, repoRoot, type Launched } from '../fixtures/app';
import { DIST_INDEX, stubNativeDialogs } from '../fixtures/uiAudit';

const OUT_DIR =
  process.env.R228_OUT ??
  (process.env.LOCALAPPDATA
    ? path.join(process.env.LOCALAPPDATA, 'ChefPDF', 'visual-refs', 'r228')
    : path.join(os.homedir(), '.local', 'share', 'chef-pdf', 'visual-refs', 'r228'));
const SWATCH_PDF =
  process.env.R228_SWATCH_PDF ?? path.join(OUT_DIR, 'swatches.pdf');
const coreDir = path.join(repoRoot, 'core');
const realCoreCmd = `uv run --project "${coreDir}" python -m chef_core`;
const uiBuilt = fs.existsSync(DIST_INDEX);

async function closeApp(l: Launched): Promise<void> {
  const proc = l.app.process();
  await Promise.race([l.app.close(), new Promise((r) => setTimeout(r, 10_000))]);
  if (proc.exitCode === null) proc.kill('SIGKILL');
}

test.skip(!uiBuilt, 'UI not built (run pnpm --filter @chef/ui build)');
test.skip(
  !fs.existsSync(path.resolve(SWATCH_PDF)),
  'set R228_SWATCH_PDF to the swatches PDF to capture R2.28 night references',
);

async function capturePageCanvas(
  canvas: import('@playwright/test').Locator,
  outputPath: string,
): Promise<void> {
  await canvas.evaluate((source) => {
    if (!(source instanceof HTMLCanvasElement)) {
      throw new Error('PDF canvas element is missing');
    }
    const page = source.closest<HTMLElement>('.page');
    if (!page) throw new Error('PDF page element is missing');
    const isolated = document.createElement('canvas');
    isolated.width = source.width;
    isolated.height = source.height;
    isolated.dataset.r228IsolatedCanvas = 'true';
    isolated.style.cssText = [
      'position:fixed',
      'left:0',
      'top:0',
      'z-index:2147483647',
      `width:${source.width}px`,
      `height:${source.height}px`,
      `filter:${getComputedStyle(page).filter}`,
    ].join(';');
    const context = isolated.getContext('2d');
    if (!context) throw new Error('Could not create isolated canvas context');
    context.drawImage(source, 0, 0);
    document.body.append(isolated);
  });
  const isolated = canvas.page().locator('[data-r228-isolated-canvas="true"]');
  try {
    await isolated.screenshot({ path: outputPath });
  } finally {
    await isolated.evaluate((element) => element.remove());
  }
}

test('ảnh tham chiếu đọc ban đêm (ngày và đêm) của Electron', async () => {
  fs.mkdirSync(OUT_DIR, { recursive: true });
  const source = path.resolve(SWATCH_PDF);
  expect(fs.existsSync(source), `thiếu PDF mẫu: ${source}`).toBe(true);
  const l = await launchApp({
    args: [source, '--force-device-scale-factor=1', '--force-color-profile=srgb'],
    env: { CHEF_CORE_CMD: realCoreCmd },
  });
  try {
    await stubNativeDialogs(l.app);
    await l.page.waitForSelector('.pdfViewer .page canvas', { timeout: 30_000 });
    const canvas = l.page.locator('.pdfViewer .page canvas').first();
    await canvas.waitFor({ state: 'visible', timeout: 30_000 });
    await l.page.setViewportSize({ width: 1700, height: 1850 });
    await l.page.locator('.zoom__value').click();
    await l.page.getByRole('menuitem', { name: '150%' }).click();
    await expect
      .poll(() =>
        canvas.evaluate((element: HTMLCanvasElement) => ({
          width: element.width,
          height: element.height,
        })),
      )
      .toEqual({ width: 1224, height: 1584 });
    const toggle = l.page.getByRole('button', { name: 'Chế độ đọc ban đêm' });
    await expect(toggle).toHaveAttribute('aria-pressed', 'false');
    await expect(l.page.locator('.pdfViewer .page').first()).toHaveCSS('filter', 'none');
    await capturePageCanvas(canvas, path.join(OUT_DIR, 'electron_r228_day.png'));

    await toggle.click();
    await expect(toggle).toHaveAttribute('aria-pressed', 'true');
    await expect(l.page.locator('.pdfViewer .page').first()).toHaveCSS(
      'filter',
      'invert(1) hue-rotate(180deg)',
    );
    await capturePageCanvas(canvas, path.join(OUT_DIR, 'electron_r228_night.png'));
  } finally {
    await closeApp(l);
  }
});
