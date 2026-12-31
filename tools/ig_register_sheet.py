#!/usr/bin/env python3
"""Create/update the local Instagram account spreadsheet (idempotent append)."""

import argparse
import os
import sys
from datetime import datetime

from openpyxl import Workbook, load_workbook
from openpyxl.styles import Alignment, Font, PatternFill
from openpyxl.utils import get_column_letter

HEADERS = [
    "Username",
    "Password",
    "Tanggal Dibuat",
    "Email Alias",
    "Gmail Sumber",
    "Nama Lengkap",
    "Tanggal Lahir",
    "Status",
    "Catatan",
]

HEADER_FILL = PatternFill("solid", fgColor="D9E1F2")
COLUMN_WIDTHS = [22, 18, 22, 40, 30, 22, 16, 14, 56]


def normalize_path(path: str) -> str:
    return os.path.abspath(os.path.expanduser(path))


def format_created_at(value: str) -> str:
    raw = (value or "").strip()
    if not raw:
        return ""
    if "/" in raw:
        return raw
    for fmt, out_fmt in (
        ("%Y-%m-%d %H:%M:%S", "%d/%m/%Y %H:%M:%S"),
        ("%Y-%m-%dT%H:%M:%S", "%d/%m/%Y %H:%M:%S"),
        ("%Y-%m-%d %H:%M", "%d/%m/%Y %H:%M"),
        ("%Y-%m-%d", "%d/%m/%Y"),
    ):
        try:
            return datetime.strptime(raw[:19], fmt).strftime(out_fmt)
        except ValueError:
            continue
    return raw


def ensure_sheet(wb, sheet_name: str):
    if sheet_name in wb.sheetnames:
        ws = wb[sheet_name]
    else:
        ws = wb.create_sheet(sheet_name)

    if ws.max_row == 1 and all(cell.value in (None, "") for cell in ws[1]):
        needs_header = True
    else:
        first = [ws.cell(row=1, column=i + 1).value for i in range(len(HEADERS))]
        normalized = [str(v).strip() if v is not None else "" for v in first]
        needs_header = normalized != HEADERS
        if needs_header and any(normalized):
            ws.insert_rows(1)

    if needs_header:
        for idx, header in enumerate(HEADERS, start=1):
            cell = ws.cell(row=1, column=idx, value=header)
            cell.font = Font(bold=True)
            cell.fill = HEADER_FILL
            cell.alignment = Alignment(horizontal="center")
        for idx, width in enumerate(COLUMN_WIDTHS, start=1):
            ws.column_dimensions[get_column_letter(idx)].width = width
    ws.freeze_panes = "A2"
    return ws


def existing_keys(ws):
    keys = set()
    for row in ws.iter_rows(min_row=2, values_only=True):
        if not row:
            continue
        username = str(row[0]).strip().lower() if row[0] is not None else ""
        password = str(row[1]).strip() if len(row) > 1 and row[1] is not None else ""
        email = str(row[3]).strip().lower() if len(row) > 3 and row[3] is not None else ""
        if not username:
            continue
        if email:
            keys.add((username, email))
        if password:
            keys.add((username, password.lower()))
    return keys


def append_record(args) -> int:
    path = normalize_path(args.path)
    parent = os.path.dirname(path)
    if parent:
        os.makedirs(parent, exist_ok=True)

    if os.path.exists(path):
        wb = load_workbook(path)
    else:
        wb = Workbook()
        wb.remove(wb.active)

    ws = ensure_sheet(wb, args.sheet)

    username = (args.username or "").strip()
    password = args.password or ""
    email = (args.email or "").strip().lower()
    if not username:
        print("ERROR: --username wajib diisi", file=sys.stderr)
        return 1

    keys = existing_keys(ws)
    key_set = set()
    if email:
        key_set.add((username.lower(), email))
    if password:
        key_set.add((username.lower(), password.lower()))
    if key_set and (key_set & keys):
        print(f"SKIPPED duplicate: {username} ({email or 'no-email'})")
        return 0

    ws.append(
        [
            args.username.strip(),
            password,
            format_created_at(args.created_at),
            args.email.strip() if args.email else "",
            args.gmail.strip() if args.gmail else "",
            args.full_name.strip() if args.full_name else "",
            args.birthday.strip() if args.birthday else "",
            (args.status or "active").strip(),
            (args.note or "").strip(),
        ]
    )
    wb.save(path)
    print(f"APPENDED {username} -> {path} [{args.sheet}]")
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    add = sub.add_parser("append", help="Append one account row (skips duplicates)")
    add.add_argument("--path", default="data/Instagram_Auto.xlsx")
    add.add_argument("--sheet", default="Instagram Auto")
    add.add_argument("--username", required=True)
    add.add_argument("--password", default="")
    add.add_argument("--created-at", dest="created_at", default="")
    add.add_argument("--email", default="")
    add.add_argument("--gmail", default="")
    add.add_argument("--full-name", dest="full_name", default="")
    add.add_argument("--birthday", default="")
    add.add_argument("--status", default="active")
    add.add_argument("--note", default="")
    add.set_defaults(func=append_record)
    return parser


def main() -> int:
    parser = build_parser()
    args = parser.parse_args()
    try:
        return args.func(args)
    except Exception as exc:  # noqa: BLE001
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
