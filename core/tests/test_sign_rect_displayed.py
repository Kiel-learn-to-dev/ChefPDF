"""R6.17: a signature box given in the displayed frame is converted to user space by the core."""

from __future__ import annotations

from pathlib import Path

import pikepdf
import pytest

from chef_core.ops.sign_common import SignCommonParams, visible_spot


def _pdf(path: Path, rotate: int) -> Path:
    doc = pikepdf.new()
    page = doc.add_blank_page(page_size=(400, 600))
    if rotate:
        page.Rotate = rotate
    doc.save(path)
    return path


def test_user_space_rect_is_untouched_by_default(tmp_path: Path) -> None:
    spot = visible_spot(_pdf(tmp_path / "a.pdf", 90), 0, [10, 20, 110, 80])
    assert spot is not None and spot.rect == (10, 20, 110, 80)


@pytest.mark.parametrize(
    ("rotate", "displayed", "expected"),
    [
        (0, [10, 20, 110, 80], (10, 20, 110, 80)),
        # /Rotate 90 (clockwise): displayed 600 x 400; displayed x runs along user y,
        # displayed y measured up from the bottom runs along user x reversed.
        (90, [120, 240, 360, 280], (120, 120, 160, 360)),
        (180, [10, 20, 110, 80], (290, 520, 390, 580)),
    ],
)
def test_displayed_rect_is_converted_to_user_space(
    tmp_path: Path, rotate: int, displayed: list[float], expected: tuple[float, ...]
) -> None:
    spot = visible_spot(_pdf(tmp_path / "a.pdf", rotate), 0, displayed, True)
    assert spot is not None
    assert spot.rect == pytest.approx(expected, abs=0.01)


def test_wire_name_is_rect_displayed() -> None:
    assert SignCommonParams.model_fields["rect_displayed"].alias == "rectDisplayed"
    assert SignCommonParams.model_fields["rect_displayed"].default is False
