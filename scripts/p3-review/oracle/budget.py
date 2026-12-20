"""ADR-010 的工作量下界與 C2 實測帳目核對。"""

from pathlib import Path

from offset import require

PAINT = 196_608
PAGE = 1_000_000_000


def check():
    records = {}
    for line in (
        (Path(__file__).resolve().parents[1] / "budget" / "runs.txt")
        .read_text(encoding="ascii")
        .splitlines()
    ):
        row = {k: int(v) for k, v in (item.split("=") for item in line.split()[1:])}
        require(row["side"] not in records)
        records[row["side"]] = row
    require(set(records) == {128, 512, 2048, 4096})
    for w, h in [(128, 128), (512, 512), (1191, 1684), (2048, 2048), (4096, 4096)]:
        p = w * h
        # 假設每頁只有填色，現行全頁畫布預扣 P、每事件預扣 1+B、合成扣 P。
        current = (PAGE - p) // (PAINT + 1 + p)
        # 額外預留 P 給最終輸出，不變更任何預算。
        reserved = (PAGE - 2 * p) // (PAINT + 1 + p)
        print(
            f"{w}x{h} P={p} quarter_ceil={-(-p // 4)} dense_init_apply={2 * p} RGBA_bytes={4 * p} "
            f"dense_init_fits={p <= PAINT} page_fill_ceiling={current} with_output={reserved}"
        )
        if w == h:
            actual = records[w]
            require(actual["runs"] == 16 and actual["bytes"] == 4 * p)
            require(actual["paint"] <= PAINT and actual["page"] == p + 5 * w)
            require(actual["page"] + actual["paint"] <= PAGE)
            print(
                "C2 single_paint_including_output",
                actual["page"] + actual["paint"] <= PAINT,
                "two_rectangles_plus_output",
                actual["page"] + actual["paint"],
            )


if __name__ == "__main__":
    check()
