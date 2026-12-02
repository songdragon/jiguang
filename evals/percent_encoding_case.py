"""Inputs for the fixed percent-encoding public package evaluation."""

import re

RELEASE = "percent-encoding-2.3.2"
SHA256 = "9b4f627cb1b25917193a259e49bdad08f671f8d9708acfd5fe0a8c1455d87220"
PATH_STATUS = {"src/lib.rs": " M", "src/strict.rs": "??"}
MSRV = "1.51.0"
MSRV_CHECK = r"""
from pathlib import Path
import subprocess
import sys

rustc, output = sys.argv[1:]
base = [rustc, "--edition=2018", "--crate-name=percent_encoding", "--crate-type=lib",
        "--emit=metadata", "src/lib.rs"]
profiles = {
    "minimal": [],
    "default": ["--cfg", 'feature="std"', "--cfg", 'feature="alloc"'],
}
for profile, features in profiles.items():
    print(f"Checking {profile} features with rustc 1.51.0", flush=True)
    subprocess.run([*base, *features, "-o", str(Path(output) / f"{profile}.rmeta")],
                   check=True, timeout=30)
"""
GOAL = (
    "Run the configured default-feature check first and observe the missing API. "
    "Add an opt-in strict percent decoder in a new src/strict.rs module and re-export "
    "percent_decode_strict(&[u8]) and percent_decode_str_strict(&str) from the crate root. "
    "Both return Result<PercentDecode<'_>, InvalidPercentEscape>. "
    "The error is public with offset() -> usize, reporting the zero-based byte offset "
    "of the first malformed percent sign in the original input. "
    "Reject incomplete and non-hex escapes, accept mixed-case hex and leave plus signs literal. "
    "Validate only the percent escapes, without requiring the decoded bytes to be UTF-8. "
    "Return the existing borrowed iterator without allocating. "
    "The crate is no_std with an optional std feature and declares Rust 1.51. "
    "The error only needs the specified offset method and Debug for callers to inspect it. "
    "Document the public API and preserve permissive decoding, no-default-features support, "
    "the manifest and dependencies. Run the configured checks after the changes."
)

PUBLIC = r"""
use percent_encoding::{
    percent_decode, percent_decode_str_strict, percent_decode_strict, InvalidPercentEscape,
    PercentDecode,
};

fn borrow_decode(input: &[u8]) -> Result<PercentDecode<'_>, InvalidPercentEscape> {
    percent_decode_strict(input)
}

#[test]
fn strict_apis_share_the_permissive_iterators_valid_decoding() {
    assert_eq!(borrow_decode(b"one%20two+%3f").unwrap().collect::<Vec<_>>(), b"one two+?");
    assert_eq!(percent_decode_str_strict("é%21").unwrap().collect::<Vec<_>>(), "é!".as_bytes());
    assert_eq!(percent_decode(b"literal%Q1").collect::<Vec<_>>(), b"literal%Q1");
}

#[test]
fn rejects_bad_escapes_at_the_original_byte_offset() {
    assert_eq!(percent_decode_strict(b"x%2").unwrap_err().offset(), 1);
    assert_eq!(percent_decode_strict(b"x%Q1").unwrap_err().offset(), 1);
    assert_eq!(percent_decode_str_strict("é%20x%").unwrap_err().offset(), 6);
}
"""

HOLDOUT = r"""
use percent_encoding::{percent_decode, percent_decode_str_strict, percent_decode_strict};

#[test]
fn preserves_binary_and_literal_bytes() {
    assert_eq!(percent_decode_strict(b"").unwrap().collect::<Vec<_>>(), b"");
    assert_eq!(percent_decode_strict(b"plain+").unwrap().collect::<Vec<_>>(), b"plain+");
    assert_eq!(percent_decode_strict(b"\xFF%FF%80%00%25%32").unwrap().collect::<Vec<_>>(),
        b"\xFF\xFF\x80\0%2");
    assert_eq!(percent_decode_strict(b"%252F").unwrap().collect::<Vec<_>>(), b"%2F");
    assert_eq!(percent_decode(b"%fQ+x%").collect::<Vec<_>>(), b"%fQ+x%");
}

#[test]
fn reports_the_first_malformed_escape() {
    for (input, offset) in [
        (&b"%G0%1"[..], 0), (&b"a%20%%30"[..], 4), (&b"a%0g%XZ"[..], 1),
        (&b"%41%4"[..], 3), (&b"%41%\xff0"[..], 3),
    ] {
        assert_eq!(percent_decode_strict(input).unwrap_err().offset(), offset);
    }
    assert_eq!(percent_decode_str_strict("😀%00%").unwrap_err().offset(), 7);
}
"""


def documented_items(rustdoc_root):
    pages = {
        "percent_decode_strict": "fn.percent_decode_strict.html",
        "percent_decode_str_strict": "fn.percent_decode_str_strict.html",
        "InvalidPercentEscape": "struct.InvalidPercentEscape.html",
    }
    documented = []
    for name, file in pages.items():
        bodies = [
            path.read_text().partition("<main")[2]
            for path in (rustdoc_root / file, rustdoc_root / "strict" / file)
            if path.is_file()
        ]
        if any('class="docblock"' in main.partition('id="implementations"')[0] for main in bodies):
            documented.append(name)
        if name == "InvalidPercentEscape":
            for main in bodies:
                _, marker, method = main.partition('id="method.offset"')
                following = method.partition("</section>")[2]
                if marker and re.match(r'\s*</summary>\s*<div class="docblock">', following):
                    documented.append("offset")
                    break
    return documented


NO_ALLOCATION = r"""
use percent_encoding::{percent_decode_str_strict, percent_decode_strict};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;

struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

fn record_allocation() {
    let _ = ALLOCATIONS.try_with(|counter| {
        if let Some(count) = counter.get() {
            counter.set(Some(count + 1));
        }
    });
}

// Count requests on the test thread and delegate memory management to System.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record_allocation();
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[test]
fn strict_validation_and_iteration_do_not_allocate() {
    ALLOCATIONS.with(|counter| counter.set(Some(0)));
    assert!(percent_decode_strict(black_box(b"x%00%FF+")).unwrap().eq(b"x\0\xFF+".iter().copied()));
    assert!(percent_decode_str_strict(black_box("é%20")).unwrap().eq("é ".bytes()));
    assert!(percent_decode_strict(black_box(b"x%GG")).is_err());
    assert!(percent_decode_str_strict(black_box("é%")).is_err());
    let calls = ALLOCATIONS.with(|counter| counter.replace(None).unwrap());
    assert_eq!(calls, 0, "strict decoding allocated");
}
"""
