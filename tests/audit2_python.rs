//! Audit 2026-12: Python class contracts the bridge must refuse rather than break.
//!
//! Each test names the behavior a caller relies on: keyword arguments in a class
//! signature, a public attribute set outside `__init__`, and a factory that
//! returns one of the unit's own classes.

use blood_anything::lang::python::exports;

fn classes(source: &str) -> Vec<blood_anything::ts::exports::ExportedClass> {
    exports("unit.py", source).1
}

fn functions(source: &str) -> Vec<blood_anything::ts::exports::ExportedFn> {
    exports("unit.py", source).0
}

#[test]
fn keyword_only_constructor_keeps_the_class_in_python() {
    let classes =
        classes("class Box:\n    def __init__(self, *, size: int):\n        self._size = size\n");
    let class = classes.first().expect("the class is exported");
    let blocker = class.blocker.as_deref().unwrap_or_default();
    assert!(
        blocker.contains("constructor takes a keyword-only parameter"),
        "blocker was {blocker:?}"
    );
}

#[test]
fn keyword_only_method_keeps_the_class_in_python() {
    let classes = classes(
        "class Greeter:\n    def __init__(self, prefix: str):\n        self._prefix = prefix\n\n    def greet(self, name: str, *, loud: bool = False) -> str:\n        return name\n",
    );
    let class = classes.first().expect("the class is exported");
    let method = class
        .methods
        .iter()
        .find(|m| m.name == "greet")
        .expect("the method is exported");
    let blocker = method.blocker.as_deref().unwrap_or_default();
    assert!(
        blocker.contains("keyword-only parameter"),
        "blocker was {blocker:?}"
    );
}

#[test]
fn public_attribute_set_outside_init_keeps_the_class_in_python() {
    let direct = classes(
        "class User:\n    def __init__(self):\n        self._name = 'a'\n\n    def rename(self, name: str) -> str:\n        self.name = name\n        return name\n",
    );
    let blocker = direct[0].blocker.as_deref().unwrap_or_default();
    assert!(
        blocker.contains("public attribute `name` set by `rename`"),
        "blocker was {blocker:?}"
    );

    let through_setattr = classes(
        "class Hidden:\n    def __init__(self):\n        self._v = 1\n\n    def publish(self) -> int:\n        setattr(self, 'value', self._v)\n        return self._v\n",
    );
    let blocker = through_setattr[0].blocker.as_deref().unwrap_or_default();
    assert!(
        blocker.contains("public attribute `value` set by `publish`"),
        "blocker was {blocker:?}"
    );
}

#[test]
fn private_attributes_still_cross() {
    let classes = classes(
        "class Point:\n    def __init__(self, x: int):\n        self._x = x\n\n    def get(self) -> int:\n        return self._x\n",
    );
    assert_eq!(classes[0].blocker, None);
}

#[test]
fn a_factory_that_returns_the_units_class_stays_in_python() {
    let functions = functions(
        "class User:\n    def __init__(self, name: str):\n        self._name = name\n\n\ndef make(name: str) -> User:\n    return User(name)\n",
    );
    let make = functions
        .iter()
        .find(|f| f.name == "make")
        .expect("the factory is exported");
    let blocker = make.blocker.as_deref().unwrap_or_default();
    assert!(
        blocker.contains("returns an instance of `User`"),
        "blocker was {blocker:?}"
    );
}

#[test]
fn a_function_that_takes_the_units_enum_stays_in_python() {
    let functions = functions(
        "from enum import Enum\n\nclass Color(Enum):\n    RED = 'red'\n\ndef label(color: Color) -> str:\n    return color.value\n",
    );
    let label = functions
        .iter()
        .find(|f| f.name == "label")
        .expect("label is exported");
    assert_eq!(
        label.blocker.as_deref(),
        Some("takes an instance of `Color`, which would cross as plain data, not as the class")
    );
}

#[test]
fn a_function_that_takes_the_units_plain_class_stays_in_python() {
    let functions = functions(
        "class User:\n    def __init__(self, name: str):\n        self.name = name\n\ndef label(user: User) -> str:\n    return user.name\n",
    );
    let label = functions
        .iter()
        .find(|f| f.name == "label")
        .expect("label is exported");
    assert_eq!(
        label.blocker.as_deref(),
        Some("takes an instance of `User`, which would cross as plain data, not as the class")
    );
}

#[test]
fn a_function_that_takes_the_units_dataclass_can_cross() {
    let functions = functions(
        "from dataclasses import dataclass\n\n@dataclass\nclass User:\n    name: str\n\ndef label(user: User) -> str:\n    return user.name\n",
    );
    let label = functions
        .iter()
        .find(|f| f.name == "label")
        .expect("label is exported");
    assert_eq!(label.blocker, None);
}

#[test]
fn json_serializable_parameter_types_still_cross() {
    let functions = functions(
        "def summarize(count: int, name: str, items: list[int], labels: dict[str, str]) -> str:\n    return name\n",
    );
    let summarize = functions
        .iter()
        .find(|f| f.name == "summarize")
        .expect("summarize is exported");
    assert_eq!(summarize.blocker, None);
}

#[test]
fn a_literal_string_hint_is_not_a_class_instance() {
    let functions = functions(
        "from typing import Literal\n\nclass User:\n    def __init__(self, name: str):\n        self._name = name\n\ndef label(tag: Literal[\"User\"]) -> Literal[\"User\"]:\n    return tag\n",
    );
    let label = functions
        .iter()
        .find(|f| f.name == "label")
        .expect("label is exported");
    assert_eq!(label.blocker, None);
}

#[test]
fn type_parameter_shadowing_module_class_is_not_blocked() {
    let functions = functions(
        "class User:\n    def __init__(self, name: str):\n        self._name = name\n\ndef identity[User](value: User) -> User:\n    return value\n",
    );
    let identity = functions
        .iter()
        .find(|f| f.name == "identity")
        .expect("identity is exported");
    assert_eq!(identity.blocker, None);
}

#[test]
fn alias_to_module_class_still_blocks_when_type_parameter_shares_name() {
    let functions = functions(
        "class User:\n    def __init__(self, name: str):\n        self._name = name\n\ntype UserAlias = User\n\ndef consume[User](value: UserAlias) -> int:\n    return 1\n\ndef create[User]() -> UserAlias:\n    return User('a')\n",
    );
    let consume = functions
        .iter()
        .find(|f| f.name == "consume")
        .expect("consume is exported");
    assert_eq!(
        consume.blocker.as_deref(),
        Some("takes an instance of `User`, which would cross as plain data, not as the class")
    );
    let create = functions
        .iter()
        .find(|f| f.name == "create")
        .expect("create is exported");
    assert_eq!(
        create.blocker.as_deref(),
        Some("returns an instance of `User`, which would cross as plain data, not as the class")
    );
}

#[test]
fn a_type_parameter_does_not_shadow_inside_a_module_alias() {
    let functions = functions(
        "class User:\n    pass\n\ntype A = User\ntype B = A\n\ndef label[A](value: B) -> str:\n    return str(value)\n",
    );
    let label = functions
        .iter()
        .find(|f| f.name == "label")
        .expect("label is exported");
    assert_eq!(
        label.blocker.as_deref(),
        Some("takes an instance of `User`, which would cross as plain data, not as the class")
    );
}

#[test]
fn a_returned_dataclass_stays_and_a_typed_dict_argument_crosses() {
    let functions = functions(
        "from dataclasses import dataclass\nfrom typing import TypedDict\n\n@dataclass\nclass User:\n    name: str\n\nclass Row(TypedDict):\n    name: str\n\ndef make(name: str) -> User:\n    return User(name)\n\ndef label(row: Row) -> str:\n    return row['name']\n",
    );
    let blocker = |name: &str| {
        functions
            .iter()
            .find(|f| f.name == name)
            .expect("exported")
            .blocker
            .clone()
    };
    assert_eq!(
        blocker("make").as_deref(),
        Some("returns an instance of `User`, which would cross as plain data, not as the class")
    );
    assert_eq!(blocker("label"), None);
}

#[test]
fn a_nested_class_does_not_block_its_outer_class() {
    let classes = classes(
        "class Outer:\n    def __init__(self):\n        self._value = 1\n\n    class Inner:\n        def __init__(self):\n            self.value = 1\n",
    );
    let outer = classes
        .iter()
        .find(|c| c.name == "Outer")
        .expect("Outer is exported");
    assert_eq!(outer.blocker, None);
}

#[test]
fn a_factory_through_a_type_alias_stays_in_python() {
    let functions = functions(
        "from typing import TypeAlias\n\nclass User:\n    def __init__(self, name: str):\n        self._name = name\n\nU: TypeAlias = User\n\ndef make(name: str) -> U:\n    return User(name)\n",
    );
    let make = functions
        .iter()
        .find(|f| f.name == "make")
        .expect("the factory is exported");
    let blocker = make.blocker.as_deref().unwrap_or_default();
    assert!(
        blocker.contains("returns an instance of `User`"),
        "blocker was {blocker:?}"
    );
}

#[test]
fn annotated_metadata_is_not_a_returned_instance() {
    let functions = functions(
        "from typing import Annotated\n\nclass User:\n    def __init__(self, name: str):\n        self._name = name\n\ndef label() -> Annotated[int, User]:\n    return 1\n\ndef make() -> Annotated[User, 'tag']:\n    return User('a')\n",
    );
    let label = functions
        .iter()
        .find(|f| f.name == "label")
        .expect("label is exported");
    assert_eq!(label.blocker, None);
    let make = functions
        .iter()
        .find(|f| f.name == "make")
        .expect("make is exported");
    let blocker = make.blocker.as_deref().unwrap_or_default();
    assert!(
        blocker.contains("returns an instance of `User`"),
        "blocker was {blocker:?}"
    );
}

#[test]
fn a_quoted_forward_reference_is_a_returned_instance() {
    let functions = functions(
        "from typing import Optional\n\nclass User:\n    def __init__(self, name: str):\n        self._name = name\n\ndef make() -> Optional[\"User\"]:\n    return User('a')\n",
    );
    let make = functions
        .iter()
        .find(|f| f.name == "make")
        .expect("make is exported");
    let blocker = make.blocker.as_deref().unwrap_or_default();
    assert!(
        blocker.contains("returns an instance of `User`"),
        "blocker was {blocker:?}"
    );
}

#[test]
fn a_nested_class_body_can_write_outer_attributes() {
    let classes = classes(
        "class Outer:\n    def __init__(self):\n        self._value = 1\n        class Inner:\n            self.value = 1\n",
    );
    let outer = classes
        .iter()
        .find(|c| c.name == "Outer")
        .expect("Outer is exported");
    let blocker = outer.blocker.as_deref().unwrap_or_default();
    assert!(
        blocker.contains("public attribute `value` set by `__init__`"),
        "blocker was {blocker:?}"
    );
}

#[test]
fn a_plain_return_type_is_not_blocked() {
    let functions = functions("def double(x: int) -> int:\n    return x * 2\n");
    assert_eq!(functions[0].blocker, None);
}

#[test]
fn a_top_level_keyword_only_function_still_crosses() {
    let functions =
        functions("def scale(x: float, *, factor: float = 2.0) -> float:\n    return x * factor\n");
    assert_eq!(functions[0].blocker, None);
    assert!(functions[0].params.iter().any(|p| p.keyword_only));
}

#[test]
fn a_nested_function_only_writes_through_a_captured_receiver() {
    for (param, captured) in [("self", false), ("self: object", false), ("", true)] {
        let source = format!(
            "class Outer:\n    def __init__(self):\n        self._x = 1\n    def clone(self) -> int:\n        def helper({param}):\n            self.value = 1\n        return 1\n"
        );
        let item = &classes(&source)[0];
        assert_eq!(item.blocker.is_some(), captured, "{item:?}");
    }
}

#[test]
fn generic_factories_preserve_type_arguments_before_dialect_mapping() {
    let source = "from typing import TypeAlias\nclass User: pass\nclass string: pass\nU: TypeAlias = User\ndef make() -> tuple[U, int]: return (User(),1)\ndef label() -> str: return 'ok'\n";
    let exported = functions(source);
    assert!(
        exported[0]
            .blocker
            .as_deref()
            .is_some_and(|s| s.contains("User")),
        "{:?}",
        exported[0]
    );
    assert_eq!(exported[1].blocker, None);
}
