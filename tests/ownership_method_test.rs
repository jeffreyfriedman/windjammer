#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "integration_tests",
))]

/// Dogfooding ownership inference tests
///
/// These tests reproduce REAL bugs found by compiling the game-host engine.
/// Each test mirrors actual game engine code patterns where the compiler incorrectly
/// adds & to arguments that should be passed by value.
///
/// THE WINDJAMMER PHILOSOPHY: The compiler handles ownership, not the user.
/// Users write clean code like `Quest::new(id, title, description)` and the
/// compiler figures out the correct Rust ownership annotations.
///
/// Bug categories reproduced here:
/// 1. Factory pattern: Quest::new(id, title, desc) generates &title, &description
/// 2. Copy type in match-bound context: stack.remove(to_remove) generates &to_remove
/// 3. Copy type self.field passed to method: transition.matches(self.current_state) generates &self.current_state
/// 4. Vec::remove with usize variable: self.dense.remove(idx) generates &idx
#[path = "common/test_utils.rs"]
mod test_utils;

// ============================================================================
// TEST 1: Factory Pattern - Quest system (narrative/quest.wj)
//
// Real game code: Quest::new(id, title, description) where all are String
// The factory function new_main_quest passes String params directly to Quest::new.
// The compiler should NOT add & to these arguments.
// ============================================================================

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_factory_pattern_string_passthrough() {
    let source = r#"
pub struct Quest {
    pub id: string,
    pub title: string,
    pub description: string,
    pub is_main_quest: bool,
    pub is_side_quest: bool,
}

impl Quest {
    pub fn new(id: string, title: string, description: string) -> Quest {
        Quest {
            id: id,
            title: title,
            description: description,
            is_main_quest: false,
            is_side_quest: true,
        }
    }

    pub fn new_main_quest(id: string, title: string, description: string) -> Quest {
        let mut quest = Quest::new(id, title, description)
        quest.is_main_quest = true
        quest.is_side_quest = false
        quest
    }
}
"#;

    let (generated, _) = test_utils::compile_via_cli_with_stderr(source);

    // The factory function should pass String args directly, NOT with &
    assert!(
        !generated.contains("Quest::new(id, &title, &description)"),
        "COMPILER BUG: Quest::new should NOT add & to String params.\n\
         The user wrote: Quest::new(id, title, description)\n\
         Compiler generated: Quest::new(id, &title, &description)\n\
         Generated:\n{}",
        generated
    );

    // Should contain the correct call (without &)
    assert!(
        generated.contains("Quest::new(id, title, description)")
            || generated.contains("Quest::new(id.clone(), title, description)")
            || generated.contains("Quest::new(id, title.clone(), description")
            || generated.contains("Quest::new(id, title.to_string(), description.to_string()")
            || generated.contains("Quest::new(id.to_string(), title.to_string(), description.to_string()"),
        "Expected Quest::new with owned String args (no &). Got:\n{}",
        generated
    );
}

// ============================================================================
// TEST 2: Factory with format! - Quest system (narrative/quest.wj)
//
// Real game code: Quest::new(id.clone(), title, format!("Collect {} {}", quantity, item_id))
// The format! macro produces an owned String. The compiler should NOT add & to it.
// ============================================================================

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_factory_pattern_format_arg() {
    let source = r#"
pub struct Quest {
    pub id: string,
    pub title: string,
    pub description: string,
}

impl Quest {
    pub fn new(id: string, title: string, description: string) -> Quest {
        Quest {
            id: id,
            title: title,
            description: description,
        }
    }
}

pub fn create_fetch_quest(id: string, title: string, item_id: string, quantity: i32) -> Quest {
    let mut quest = Quest::new(id, title, format!("Collect {} {}", quantity, item_id))
    quest
}
"#;

    let (generated, _) = test_utils::compile_via_cli_with_stderr(source);

    // format! returns owned String - should NOT be &format!(...)
    assert!(
        !generated.contains("&format!"),
        "COMPILER BUG: format!() already returns String, should NOT add &.\n\
         Generated:\n{}",
        generated
    );

    // title should not be &title either
    assert!(
        !generated.contains("&title"),
        "COMPILER BUG: title is String passed to String param, should NOT add &.\n\
         Generated:\n{}",
        generated
    );
}

// ============================================================================
// TEST 3: Copy type in match-bound context - Inventory system (inventory/inventory.wj)
//
// Real game code: Inside `if let Some(stack) = slot`, calling stack.remove(to_remove)
// where to_remove is u32 (Copy type from .min() call).
// The compiler should NOT add & to Copy type arguments.
// ============================================================================

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_copy_type_in_match_bound_method_call() {
    let source = r#"
pub struct ItemStack {
    quantity: u32,
}

impl ItemStack {
    pub fn remove(amount: u32) {
        self.quantity = self.quantity - amount
    }

    pub fn quantity() -> u32 {
        self.quantity
    }

    pub fn is_empty() -> bool {
        self.quantity == 0
    }
}

pub fn remove_items(mut slots: Vec<Option<ItemStack>>, quantity: u32) -> u32 {
    let mut removed: u32 = 0
    let mut remaining: u32 = quantity

    for slot in slots {
        if remaining == 0 {
            break
        }

        if let Some(stack) = slot {
            let to_remove = remaining.min(stack.quantity())
            stack.remove(to_remove)
            removed = removed + to_remove
            remaining = remaining - to_remove
        }
    }

    removed
}
"#;

    let (generated, _) = test_utils::compile_via_cli_with_stderr(source);

    // to_remove is u32 (Copy), should NOT be &to_remove
    assert!(
        !generated.contains("stack.remove(&to_remove)"),
        "COMPILER BUG: to_remove is u32 (Copy type), should NOT add &.\n\
         The user wrote: stack.remove(to_remove)\n\
         Generated:\n{}",
        generated
    );
}
// ============================================================================
// TEST 7: Borrow conflict in match on self.method() with arm mutation (E0502)
//         (scene/manager.wj)
//
// Real game code: pop_scene() calls self.current_scene_id() in a match,
// then self.paused_scenes.remove(current) in the arm body.
// current_scene_id() returns Option<&str> which borrows self immutably.
// remove() needs &mut self.paused_scenes, creating a borrow conflict.
//
// The compiler must detect this pattern and break the borrow by extracting
// the scrutinee into an owned temporary, e.g.:
//   let __match_borrow_break = self.current_scene_id();
//   match __match_borrow_break { ... }
// (owned Option borrow-break; `.as_ref()` is not required)
// ============================================================================

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_borrow_conflict_match_self_method_with_arm_mutation() {
    let source = r#"
use std::collections::HashSet

pub struct SceneManager {
    scene_stack: Vec<string>,
    paused_scenes: HashSet<string>,
}

impl SceneManager {
    pub fn current_scene_id(self) -> Option<string> {
        if self.scene_stack.len() > 0 {
            self.scene_stack.get(self.scene_stack.len() - 1)
        } else {
            None
        }
    }

    pub fn pop_scene(self) {
        if self.scene_stack.len() > 0 {
            let popped = self.scene_stack.remove(self.scene_stack.len() - 1)
            self.paused_scenes.remove(popped)

            match self.current_scene_id() {
                Some(current) => {
                    self.paused_scenes.remove(current)
                }
                None => {}
            }
        }
    }
}
"#;

    let (generated, _) = test_utils::compile_via_cli_with_stderr(source);

    assert!(
        !generated.contains("match self.current_scene_id()"),
        "COMPILER BUG: match on self.current_scene_id() with arm mutation causes E0502.\n\
         The compiler should extract the scrutinee into an owned temporary.\n\
         Generated:\n{}",
        generated
    );

    assert!(
        generated.contains("__match_borrow_break"),
        "COMPILER BUG: Expected borrow-break pattern for match on self.method() with arm mutation.\n\
         Generated:\n{}",
        generated
    );

    assert!(
        generated.contains("pub fn pop_scene(&mut self"),
        "COMPILER BUG: pop_scene mutates fields, should be &mut self.\n\
         Generated:\n{}",
        generated
    );
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_auto_wrap_function_pointer_in_iterator_adapter() {
    let source = r#"
pub struct Item {
    pub name: string,
    pub value: i32,
    pub active: bool,
}

pub struct Inventory {
    items: Vec<Item>,
}

impl Inventory {
    pub fn new() -> Inventory {
        Inventory { items: Vec::new() }
    }

    /// Count items matching a predicate - uses filter with function pointer
    pub fn count_where(self, predicate: fn(Item) -> bool) -> usize {
        self.items.filter(predicate).count()
    }

    /// Check if any item matches - uses any with function pointer
    pub fn any_match(self, predicate: fn(Item) -> bool) -> bool {
        self.items.any(predicate)
    }

    /// Find first matching item - uses find with function pointer
    pub fn find_item(self, predicate: fn(Item) -> bool) -> Option<&Item> {
        self.items.find(predicate)
    }

    /// Count items NOT matching - uses filter with negated function pointer
    pub fn count_not_matching(self, predicate: fn(Item) -> bool) -> usize {
        self.items.filter(|e| !predicate(e)).count()
    }
}
"#;

    let (generated, stderr) = test_utils::compile_via_cli_with_stderr(source);
    eprintln!("=== Generated Code ===\n{}", generated);
    eprintln!("=== Compiler Stderr ===\n{}", stderr);

    // The key check: bare function pointers passed to .filter(), .any(), .find()
    // must be wrapped in closures, NOT passed directly.
    //
    // GOOD: .filter(|__e| predicate(__e))
    // BAD:  .filter(predicate)
    //
    // Bare `predicate` causes E0631 because .filter() on iter() expects
    // FnMut(&&Item) -> bool, but fn(&Item) -> bool doesn't match.

    // Check filter(predicate) is wrapped
    assert!(
        !generated.contains(".filter(predicate)"),
        "COMPILER BUG: Bare function pointer 'predicate' passed to .filter().\n\
         This causes E0631 because .filter() on iter() expects FnMut(&&Item),\n\
         but fn(&Item) doesn't auto-deref. Must wrap: .filter(|__e| predicate(__e))\n\
         Generated:\n{}",
        generated
    );

    // Check any(predicate) is wrapped
    assert!(
        !generated.contains(".any(predicate)"),
        "COMPILER BUG: Bare function pointer 'predicate' passed to .any().\n\
         Must wrap: .any(|__e| predicate(__e))\n\
         Generated:\n{}",
        generated
    );

    // Check find(predicate) is wrapped
    assert!(
        !generated.contains(".find(predicate)"),
        "COMPILER BUG: Bare function pointer 'predicate' passed to .find().\n\
         Must wrap: .find(|__e| predicate(__e))\n\
         Generated:\n{}",
        generated
    );

    // Verify the closure wrapper pattern exists (any reasonable wrapping)
    // The pattern should be something like |__e| predicate(__e) or |e| predicate(e)
    let has_filter_wrapper = generated.contains(".filter(|") && generated.contains("predicate(");
    assert!(
        has_filter_wrapper,
        "COMPILER BUG: Expected .filter() to have a closure wrapper around 'predicate'.\n\
         Generated:\n{}",
        generated
    );

    let has_any_wrapper =
        generated.contains(".any(|") && (generated.matches("predicate(").count() >= 2); // at least filter + any
    assert!(
        has_any_wrapper,
        "COMPILER BUG: Expected .any() to have a closure wrapper around 'predicate'.\n\
         Generated:\n{}",
        generated
    );

    // The manually-written closure in count_not_matching stays a closure. `filter` hands it `&&Item` and
    // `predicate` takes an owned `Item`, so the element is copied out with `Item::clone(e)`, which takes
    // `&&Item` to `&Item` by deref coercion (ADR-0051 D1.3). Every spelling below is ill-typed Rust:
    // `predicate(e)` passes `&&Item`, `predicate(*e)` passes `&Item` (or moves out of the borrow), and
    // `predicate(e.clone())` clones the outer reference and passes `&Item`.
    assert!(
        generated.contains("|e| !predicate(Item::clone(e))")
            || generated.contains("move |e| !predicate(Item::clone(e))"),
        "Manually written closure should copy the borrowed element with Item::clone(e). Generated:\n{}",
        generated
    );
    for bad in ["predicate(*e)", "predicate(e)", "predicate(e.clone())"] {
        assert!(
            !generated.contains(bad),
            "COMPILER BUG: `{}` does not type-check for a non-Copy Item behind &&Item. Generated:\n{}",
            bad,
            generated
        );
    }
    // The auto-wrapped fn pointers: `any` hands `&Item`, `filter` and `find` hand `&&Item`.
    assert!(
        generated.contains("|__e| predicate(Item::clone(__e))"),
        "Auto-wrapped fn pointer should copy the borrowed element. Generated:\n{}",
        generated
    );
    assert!(
        !generated.contains("predicate(__e)"),
        "COMPILER BUG: bare borrowed element passed to an owned fn(Item). Generated:\n{}",
        generated
    );
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_fn_pointer_over_copy_element_derefs() {
    let source = r#"
pub struct Cell {
    pub n: i32,
}

pub struct Grid {
    cells: Vec<Cell>,
}

impl Grid {
    pub fn count_where(self, predicate: fn(Cell) -> bool) -> usize {
        self.cells.filter(predicate).count()
    }

    pub fn any_match(self, predicate: fn(Cell) -> bool) -> bool {
        self.cells.any(predicate)
    }
}
"#;
    let (generated, _) = test_utils::compile_via_cli_with_stderr(source);
    assert!(
        generated.contains("|__e| predicate(**__e)"),
        "filter hands &&Cell: a Copy element is read through two derefs. Generated:\n{}",
        generated
    );
    assert!(
        generated.contains("|__e| predicate(*__e)"),
        "any hands &Cell: a Copy element is read through one deref. Generated:\n{}",
        generated
    );
    for line in generated.lines().filter(|l| l.contains("predicate(")) {
        assert!(
            !line.contains(".clone(") && !line.contains("::clone("),
            "A Copy element is not cloned: {}\nGenerated:\n{}",
            line,
            generated
        );
    }
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_fn_pointer_over_owned_element_moves() {
    let source = r#"
pub struct Item {
    pub name: string,
}

pub struct Inventory {
    items: Vec<Item>,
}

impl Inventory {
    pub fn any_match(self, predicate: fn(Item) -> bool) -> bool {
        self.items.into_iter().any(predicate)
    }
}
"#;
    let (generated, _) = test_utils::compile_via_cli_with_stderr(source);
    assert!(
        generated.contains("|__e| predicate(__e)"),
        "into_iter hands an owned Item: it moves into the owned formal. Generated:\n{}",
        generated
    );
    assert!(
        !generated.contains("compile_error!"),
        "An owned element is not a diagnostic. Generated:\n{}",
        generated
    );
    assert!(
        !generated.contains("Item::clone(") && !generated.contains("predicate(__e.clone())"),
        "An owned element (into_iter) moves into an owned formal; it is never cloned (ADR-0051 D1.3). Generated:\n{}",
        generated
    );
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_fn_pointer_over_non_clone_element_is_a_diagnostic() {
    let source = r#"
pub struct Item {
    pub on_done: fn(i32) -> i32,
}

pub struct Inventory {
    items: Vec<Item>,
}

impl Inventory {
    pub fn any_match(self, predicate: fn(Item) -> bool) -> bool {
        self.items.any(predicate)
    }
}
"#;
    let (generated, _) = test_utils::compile_via_cli_with_stderr(source);
    assert!(
        generated.contains("compile_error!") && generated.contains("function pointer `predicate`") && generated.contains("is not Clone"),
        "A non-Clone Item behind a borrowed element needs a Windjammer diagnostic naming the fn pointer. Generated:\n{}",
        generated
    );
}

/// The element must be handed over as the receiver method declares it, and the result must not be a diagnostic.
fn assert_fn_pointer_arg(source: &str, expected: &str, why: &str) {
    let (generated, _) = test_utils::compile_via_cli_with_stderr(source);
    assert!(
        generated.contains(expected),
        "{} Expected `{}`. Generated:\n{}",
        why,
        expected,
        generated
    );
    assert!(
        !generated.contains("compile_error!"),
        "{} No diagnostic expected. Generated:\n{}",
        why,
        generated
    );
}

/// The source must be rejected with a Windjammer diagnostic that contains `needle`.
fn assert_fn_pointer_diagnostic(source: &str, needle: &str, why: &str) {
    let (generated, _) = test_utils::compile_via_cli_with_stderr(source);
    assert!(
        generated.contains("compile_error!") && generated.contains(needle),
        "{} Expected a diagnostic with `{}`. Generated:\n{}",
        why,
        needle,
        generated
    );
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_fn_pointer_option_map_moves_owned_value() {
    let source = r#"
pub struct Item {
    pub name: string,
}

pub fn name_len(opt: Option<Item>, f: fn(Item) -> i32) -> Option<i32> {
    opt.map(f)
}
"#;
    assert_fn_pointer_arg(
        source,
        "|__e| f(__e)",
        "Option<Item>::map hands its closure an owned Item.",
    );
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_fn_pointer_result_map_moves_owned_value() {
    let source = r#"
pub struct Item {
    pub name: string,
}

pub fn name_len(res: Result<Item, string>, f: fn(Item) -> i32) -> Result<i32, string> {
    res.map(f)
}
"#;
    assert_fn_pointer_arg(
        source,
        "|__e| f(__e)",
        "Result<Item, E>::map hands its closure an owned Item.",
    );
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_fn_pointer_element_with_hand_written_clone_impl_is_cloned() {
    let source = r#"
pub struct Item {
    pub on_done: fn(i32) -> i32,
}

impl Clone for Item {
    fn clone(self) -> Item {
        Item { on_done: self.on_done }
    }
}

pub struct Inventory {
    items: Vec<Item>,
}

impl Inventory {
    pub fn any_match(self, predicate: fn(Item) -> bool) -> bool {
        self.items.any(predicate)
    }
}
"#;
    assert_fn_pointer_arg(
        source,
        "|__e| predicate(Item::clone(__e))",
        "A hand-written `impl Clone` makes Item Clone.",
    );
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_fn_pointer_element_with_listed_clone_derive_is_cloned() {
    let source = r#"
@derive(Clone)
pub struct Item {
    pub on_done: fn(i32) -> i32,
}

pub struct Inventory {
    items: Vec<Item>,
}

impl Inventory {
    pub fn any_match(self, predicate: fn(Item) -> bool) -> bool {
        self.items.any(predicate)
    }
}
"#;
    assert_fn_pointer_arg(
        source,
        "|__e| predicate(Item::clone(__e))",
        "A listed `@derive(Clone)` makes Item Clone.",
    );
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_fn_pointer_enum_element_is_cloned() {
    let source = r#"
pub enum Shape {
    Circle(string),
    Square(string),
}

pub fn any_shape(shapes: Vec<Shape>, predicate: fn(Shape) -> bool) -> bool {
    shapes.any(predicate)
}
"#;
    assert_fn_pointer_arg(
        source,
        "|__e| predicate(Shape::clone(__e))",
        "Every enum derives Clone.",
    );
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_fn_pointer_alias_element_is_decided_by_its_target() {
    let source = r#"
pub struct Item {
    pub on_done: fn(i32) -> i32,
}

type Thing = Item

pub fn any_thing(things: Vec<Thing>, predicate: fn(Thing) -> bool) -> bool {
    things.any(predicate)
}
"#;
    assert_fn_pointer_diagnostic(
        source,
        "is not Clone",
        "An alias is its target (ADR-0051 D3): Item is not Clone.",
    );
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_fn_pointer_clone_bounded_generic_element_is_cloned() {
    let source = r#"
pub fn any_of<T: Clone>(items: Vec<T>, predicate: fn(T) -> bool) -> bool {
    items.any(predicate)
}
"#;
    assert_fn_pointer_arg(
        source,
        "|__e| predicate(T::clone(__e))",
        "A `T: Clone` bound makes T Clone.",
    );
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_fn_pointer_unbounded_generic_element_passes_as_written() {
    let source = r#"
pub fn any_of<T>(items: Vec<T>, predicate: fn(T) -> bool) -> bool {
    items.any(predicate)
}
"#;
    assert_fn_pointer_arg(
        source,
        "|__e| predicate(__e)",
        "An unbounded T is not decided Clone or not: the call is passed as written, never an error.",
    );
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_fn_pointer_impl_clone_bounded_generic_element_is_cloned() {
    let source = r#"
pub struct Bag<T> {
    items: Vec<T>,
}

impl<T: Clone> Bag<T> {
    pub fn any_match(self, predicate: fn(T) -> bool) -> bool {
        self.items.any(predicate)
    }
}
"#;
    assert_fn_pointer_arg(source, "|__e| predicate(T::clone(__e))", "An `impl<T: Clone>` bound makes T Clone.");
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_fn_pointer_crate_type_shadowing_a_std_name_is_decided_by_the_crate() {
    let source = r#"
pub struct Sender {
    pub on_done: fn(i32) -> i32,
}

pub fn any_sender(senders: Vec<Sender>, predicate: fn(Sender) -> bool) -> bool {
    senders.any(predicate)
}
"#;
    assert_fn_pointer_diagnostic(
        source,
        "is not Clone",
        "The crate's own `Sender` is not Clone: its declaration wins over the std surface's `Sender<T>`.",
    );
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_fn_pointer_after_map_takes_the_mapped_item() {
    let source = r#"
pub struct Item {
    pub name: string,
}

pub struct Tag {
    pub name: string,
}

pub fn any_tag(xs: Vec<Item>, g: fn(&Item) -> Tag, f: fn(Tag) -> bool) -> bool {
    xs.iter().map(g).any(f)
}
"#;
    assert_fn_pointer_arg(
        source,
        "|__e| f(__e)",
        "map(g) yields the Tag g declares; any hands it to f owned.",
    );
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_fn_pointer_filter_after_map_clones_the_mapped_item() {
    let source = r#"
pub struct Item {
    pub name: string,
}

pub struct Tag {
    pub name: string,
}

pub fn tags(xs: Vec<Item>, g: fn(&Item) -> Tag, f: fn(Tag) -> bool) -> Vec<Tag> {
    xs.iter().map(g).filter(f).collect()
}
"#;
    assert_fn_pointer_arg(
        source,
        "|__e| f(Tag::clone(__e))",
        "map(g) yields the Tag g declares; filter lends it, so an owned fn(Tag) gets a clone.",
    );
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_written_closure_after_map_passes_as_written() {
    let source = r#"
pub struct Item {
    pub name: string,
}

pub fn any_long(xs: Vec<Item>, pred: fn(usize) -> bool) -> bool {
    xs.iter().map(|x| x.name.len()).any(|n| pred(n))
}
"#;
    assert_fn_pointer_arg(
        source,
        "pred(n)",
        "A written closure after map compiles as before, whether or not the item type is decided.",
    );
}

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_written_closure_over_undecided_iterator_item_passes_as_written() {
    let source = r#"
pub fn any_of(items: Vec<Unknown>, predicate: fn(Unknown) -> bool) -> bool {
    items.iter().map(|e| e.inner()).any(|x| predicate(x))
}
"#;
    assert_fn_pointer_arg(
        source,
        "predicate(x)",
        "An iterator item whose type is not decided is passed as written, never turned into an error.",
    );
}

// ============================================================================
// TEST: Auto-infer mut for parameters when mutating methods called on them
//
// Real game code pattern (from assets/loader.wj):
//   pub fn load_game_level(loader: AssetLoader, level_name: String) -> ... {
//       let tilemap = loader.load(...)
//       let texture = loader.load(...)
//   }
//
// BUG: .load() takes &mut self, so Rust needs `mut loader: AssetLoader`.
// Without `mut`, Rust gives E0596: cannot borrow `loader` as mutable.
//
// THE WINDJAMMER WAY: The compiler automatically infers `mut` for parameters
// when methods requiring `&mut self` are called on them. The user writes
// the clean `loader: AssetLoader` and the compiler handles mutability.
// ============================================================================

#[test]
#[cfg_attr(tarpaulin, ignore)]
fn test_auto_infer_mut_for_parameter_with_mutating_method_calls() {
    let source = r#"
pub struct ResourcePool {
    items: Vec<string>,
    count: i32,
}

impl ResourcePool {
    pub fn new() -> ResourcePool {
        ResourcePool { items: Vec::new(), count: 0 }
    }

    /// This method mutates self (pushes to items, increments count)
    pub fn add(self, item: string) {
        self.items.push(item)
        self.count = self.count + 1
    }

    /// This method only reads self
    pub fn size(self) -> i32 {
        self.count
    }
}

/// Function that takes owned ResourcePool and calls mutating methods on it
/// THE WINDJAMMER WAY: User writes `pool: ResourcePool` without `mut`,
/// compiler infers `mut` because .add() requires self
/// NOTE: string literals auto-convert to string (no .to_string() needed!)
pub fn fill_pool(pool: ResourcePool) {
    pool.add("water")
    pool.add("food")
    pool.add("ammo")
}

/// Function that takes owned ResourcePool but only reads it
/// Should NOT get mut
pub fn check_pool(pool: ResourcePool) -> i32 {
    pool.size()
}
"#;

    let (generated, stderr) = test_utils::compile_via_cli_with_stderr(source);
    eprintln!("=== Generated Code ===\n{}", generated);
    eprintln!("=== Compiler Stderr ===\n{}", stderr);

    // fill_pool: pool has .add() called on it, which requires &mut self.
    // The compiler infers &mut ResourcePool (mutable borrow) since pool is mutated
    // but not returned. This is idiomatic Rust.
    // GOOD: fn fill_pool(pool: &mut ResourcePool) OR fn fill_pool(mut pool: ResourcePool)
    let fill_pool_line = generated.lines().find(|l| l.contains("fn fill_pool"));
    assert!(
        fill_pool_line.is_some(),
        "fill_pool function should exist in generated code.\nGenerated:\n{}",
        generated
    );
    let fill_line = fill_pool_line.unwrap();
    assert!(
        fill_line.contains("&mut ResourcePool") || fill_line.contains("mut pool"),
        "COMPILER BUG: Parameter 'pool' in fill_pool should be mutable.\n\
         Expected either `pool: &mut ResourcePool` or `mut pool: ResourcePool`.\n\
         Got: {}\n\
         Generated:\n{}",
        fill_line,
        generated
    );

    // check_pool: pool only has .size() called, which requires &self (read-only).
    // The parameter should NOT have `mut`.
    let check_pool_line = generated.lines().find(|l| l.contains("fn check_pool"));
    if let Some(line) = check_pool_line {
        assert!(
            !line.contains("mut pool") && !line.contains("&mut"),
            "Read-only parameter 'pool' in check_pool should NOT be inferred as 'mut'.\n\
             Line: {}\n\
             Generated:\n{}",
            line,
            generated
        );
    }
}
