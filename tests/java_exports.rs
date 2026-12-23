use blood_anything::lang::java::exports;

fn names(out: &[blood_anything::ts::exports::ExportedFn]) -> Vec<&str> {
    out.iter().map(|f| f.name.as_str()).collect()
}

#[test]
fn a_record_exports_its_public_static_methods() {
    let src = "package acme;\n\
        public record Point(int x, int y) {\n\
            public static Point origin() { return new Point(0, 0); }\n\
            public static int sum(int a, int b) { return a + b; }\n\
        }\n";
    let out = exports("acme/Point.java", src);
    assert_eq!(names(&out), vec!["origin", "sum"]);
    assert_eq!(
        out[1].prototype.as_deref(),
        Some("acme.Point.sum(int a, int b)")
    );
    assert_eq!(out[1].blocker, None);
}

#[test]
fn an_interface_exports_its_static_helpers_only() {
    let src = "package acme;\n\
        public interface Ops {\n\
            static int twice(int n) { return n * 2; }\n\
            int instance();\n\
            private static int hidden() { return 0; }\n\
        }\n";
    let out = exports("acme/Ops.java", src);
    assert_eq!(names(&out), vec!["twice"]);
    assert_eq!(out[0].blocker, None);
}

#[test]
fn an_enum_exports_its_public_static_methods() {
    let src = "package acme;\n\
        public enum Color {\n\
            RED;\n\
            public static int weight() { return 1; }\n\
        }\n";
    let out = exports("acme/Color.java", src);
    assert_eq!(names(&out), vec!["weight"]);
}

#[test]
fn a_public_nested_class_exports_under_its_outer_name() {
    let src = "package acme;\n\
        public class Outer {\n\
            public static int top() { return 1; }\n\
            public static class Inner {\n\
                public static int twice(int n) { return n * 2; }\n\
            }\n\
        }\n";
    let out = exports("acme/Outer.java", src);
    assert_eq!(names(&out), vec!["top", "twice"]);
    assert_eq!(
        out[1].prototype.as_deref(),
        Some("acme.Outer.Inner.twice(int n)")
    );
    assert_eq!(
        blood_anything::lang::java::receiver(&out[1]),
        ("acme.Outer$Inner".into(), "twice".into())
    );
}

#[test]
fn a_package_private_type_and_a_private_static_method_stay_out() {
    let src = "package acme;\n\
        record Hidden(int x) { public static int n() { return 1; } }\n\
        public class Shown {\n\
            private static int secret() { return 1; }\n\
            public static int open() { return 2; }\n\
        }\n";
    let out = exports("acme/Shown.java", src);
    assert_eq!(names(&out), vec!["open"]);
}
