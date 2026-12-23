use blood_anything::lang::{holds_state, java, kotlin};

fn kotlin_blocker(path: &str, source: &str, name: &str) -> Option<String> {
    kotlin::exports(path, source)
        .into_iter()
        .find(|f| f.name == name)
        .expect("the function is exported")
        .blocker
}

fn java_blocker(path: &str, source: &str, name: &str) -> Option<String> {
    java::exports(path, source)
        .into_iter()
        .find(|f| f.name == name)
        .expect("the method is exported")
        .blocker
}

#[test]
fn kotlin_property_getter_runs_inside_the_caller() {
    // `age` takes nothing and its own text names no clock call; the getter it reads does.
    let clock =
        "val started: Long get() = System.currentTimeMillis()\n\nfun age(): Long = started\n";
    let why =
        kotlin_blocker("time.kt", clock, "age").expect("age reads the clock through `started`");
    assert!(why.contains("clock"), "{why}");

    // An initializer runs at load, so the port would hold another machine's value.
    let env = "val home: String = System.getenv(\"HOME\")\n\nfun homeDir(): String = home\n";
    let why = kotlin_blocker("home.kt", env, "homeDir").expect("homeDir reads the environment");
    assert!(why.contains("environment"), "{why}");

    // A property whose value is a literal carries no effect: the control must stay pure.
    let literal = "val started: Long = 5L\n\nfun age(): Long = started\n";
    assert_eq!(kotlin_blocker("literal.kt", literal, "age"), None);
}

#[test]
fn kotlin_property_chains_and_shadowing_are_read_correctly() {
    // The getter of `a` reads `b`, whose getter reads the clock.
    let chain = "val a: Long get() = b\nval b: Long get() = System.currentTimeMillis()\n\nfun age(): Long = a\n";
    let why =
        kotlin_blocker("chain.kt", chain, "age").expect("age reads the clock through two getters");
    assert!(why.contains("clock"), "{why}");

    // A parameter shadows the property, so the body reads the parameter.
    let shadow = "val started: Long get() = System.currentTimeMillis()\n\nfun shadow(started: Long): Long { return started }\n";
    assert_eq!(kotlin_blocker("shadow.kt", shadow, "shadow"), None);

    // The function's own name is not a read of the property with the same name.
    let named =
        "val started: Long get() = System.currentTimeMillis()\n\nfun started(): Int { return 1 }\n";
    assert_eq!(kotlin_blocker("named.kt", named, "started"), None);
}

#[test]
fn kotlin_getter_scope_is_not_the_function_parameter_scope() {
    // The parameter `b` does not shadow `b` inside the getter of `a`: the getter has its own
    // scope, and it reads the environment.
    let source = "val a: String get() = b\nval b: String get() = System.getenv(\"HOME\")\n\nfun home(b: String): String = a\n";
    let why = kotlin_blocker("scope.kt", source, "home").expect("the getter is in scope");
    assert!(why.contains("environment"), "{why}");
}

#[test]
fn kotlin_string_literals_and_comments_are_not_property_reads() {
    let source = "val started: Long get() = System.currentTimeMillis()\n\nfun label(): String = \"started\"\n";
    assert_eq!(kotlin_blocker("label.kt", source, "label"), None);
}

#[test]
fn kotlin_property_clock_with_parameters_is_still_clock_state() {
    let source = "val started: Long get() = System.currentTimeMillis()\n\nfun age(offset: Long): Long = started + offset\n";
    let why = kotlin_blocker("offset.kt", source, "age").expect("age reads the clock");
    assert_eq!(why, "reads the clock (`System.currentTimeMillis`)");
    assert!(holds_state(&why), "a caller must inherit this reason");

    // The bridge propagates the reason to a function that calls `age`.
    let fns = kotlin::exports(
        "offset.kt",
        "val started: Long get() = System.currentTimeMillis()\n\nfun age(offset: Long): Long = started + offset\nfun wrap(offset: Long): Long = age(offset)\n",
    );
    let states = blood_anything::bridge::state_through_calls(&fns);
    let wrap = fns.iter().position(|f| f.name == "wrap").unwrap();
    assert!(
        states[wrap]
            .as_deref()
            .is_some_and(|why| why.contains("clock")),
        "wrap must inherit the clock state: {:?}",
        states[wrap]
    );
}

#[test]
fn kotlin_property_owner_resolves_the_bare_name() {
    // The bare `started` is the top-level literal, not `Clock.started`.
    let source = "object Clock {\n  val started: Long get() = System.currentTimeMillis()\n}\nval started: Long = 5L\n\nfun age(): Long = started\n";
    assert_eq!(kotlin_blocker("owner.kt", source, "age"), None);
}

#[test]
fn java_static_final_initialized_from_the_clock_is_not_pure() {
    let source = "public class T {\n  static final long START = System.currentTimeMillis();\n  public static long age() { return START; }\n}\n";
    let why = java_blocker("T.java", source, "age").expect("age reads a clock-derived constant");
    assert!(why.contains("static field"), "{why}");

    let literal = "public class T {\n  static final long START = 5L;\n  public static long age() { return START; }\n}\n";
    assert_eq!(java_blocker("T.java", literal, "age"), None);

    // A blank final field set in a static initializer runs at load too.
    let block = "public class T {\n  static final long START;\n  static { START = System.currentTimeMillis(); }\n  public static long age() { return START; }\n}\n";
    let why = java_blocker("T.java", block, "age").expect("age reads a clock-derived constant");
    assert!(why.contains("static field"), "{why}");

    // A block-local with the same name hides the field; the field is still the literal 5L.
    let shadowed = "public class T {\n  static final long START = 5L;\n  static { long START; START = System.currentTimeMillis(); }\n  public static long age() { return START; }\n}\n";
    assert_eq!(java_blocker("T.java", shadowed, "age"), None);
}

#[test]
fn java_static_shadow_expires_at_the_end_of_its_block() {
    let source = "public class T { static final long START; static { { long START; } START = System.currentTimeMillis(); } public static long age() {return START;} }";
    assert!(
        java_blocker("T.java", source, "age")
            .unwrap()
            .contains("static field")
    );
}

#[test]
fn getter_calls_participate_in_state_propagation_only_when_reached() {
    let src = "fun stamp(): Long = System.currentTimeMillis()\nval started: Long get() = stamp()\nfun age(): Long = started\nfun identity(measureTimeMillisResult: Long): Long = measureTimeMillisResult\nfun local(): Long { val started = 1L; return started }\n";
    let fns = kotlin::exports("clock.kt", src);
    let states = blood_anything::bridge::state_through_calls(&fns);
    let index = |name: &str| fns.iter().position(|f| f.name == name).unwrap();
    assert!(fns[index("age")].calls.iter().any(|call| call == "stamp"));
    assert!(
        states[index("age")]
            .as_deref()
            .is_some_and(|s| s.contains("clock"))
    );
    for name in ["identity", "local"] {
        assert_eq!(states[index(name)], None);
        assert_eq!(fns[index(name)].blocker, None);
    }
}
