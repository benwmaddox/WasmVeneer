//! `wasmveneer glue`: the TypeScript it writes for a module's exports. (Run against the real module by hand
//! with Node, which runs TypeScript; these check what it says.)

use wasmveneer::glue::glue;

const SHOP: &str = include_str!("../examples/opening_hours.vn");

#[test]
fn shop_glue() {
    let ts = glue(SHOP, "opening_hours.vn", Some("INPUT")).unwrap();
    for part in [
        // a type whose names cover it is a union of them; one whose names do not is a number
        "export const Weekday = {\n  Mon: 0,",
        "export type Weekday = (typeof Weekday)[keyof typeof Weekday];",
        "export type Clock = number;",
        // text written into the region, with its bounds known while compiling
        "is_open_at(day: number, time: string): number;",
        "if (next + b.length > 4160) throw new RangeError(`text does not fit in INPUT (64 bytes)",
        "const [time_at, time_len] = text(time);",
        // a typed param, checked on entry
        "@param day a Weekday (v >= 0 && v < 0 + 7); the module traps on any other value",
        "staff_needed(day: Weekday): number;",
    ] {
        assert!(ts.contains(part), "expected {part:?} in:\n{ts}");
    }
    let e = glue(SHOP, "opening_hours.vn", None).unwrap_err();
    assert!(e.contains("is_open_at takes a text"), "{e}");
    let e = glue(SHOP, "opening_hours.vn", Some("NOWHERE")).unwrap_err();
    assert!(e.contains("the source has no layout region NOWHERE"), "{e}");
}

#[test]
fn values_cross_as_the_host_types() {
    let src = "export memory 1;\nlayout { INPUT at 1024: 32; }\n\
               import \"env\" \"seen\" fn seen(text t, long n) : bool;\n\
               export fn pass(text s, bool flag) : long { if seen(s, 7L) && flag { 1L } else { 2L } }\n\
               export fn big() : uint { -1 as uint }\n";
    let ts = glue(src, "m.vn", Some("INPUT")).unwrap();
    for part in [
        "seen(t: string, n: bigint): boolean;",
        "seen: (t: number, t__len: number, n: bigint) => (imports.env.seen(decoder.decode(bytes().subarray(t, t + t__len)), n) ? 1 : 0),",
        "pass(s: string, flag: boolean): bigint;",
        "return e.pass(s_at, s_len, (flag ? 1 : 0));",
        "return (e.big() >>> 0);",
    ] {
        assert!(ts.contains(part), "expected {part:?} in:\n{ts}");
    }
}
