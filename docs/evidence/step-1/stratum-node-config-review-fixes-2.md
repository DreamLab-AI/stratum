# stratum-node-config: review fixes, round 2

Scope: `crates/stratum-node-config` only. This answers Part C of
`docs/reviews/step-1-code-review-round-2.md`:

- the array-editor findings C2.1 to C2.5;
- the three lows in C3b on `lib.rs`, `config.rs`, `error.rs` and `seed.rs`;
- the checker notes and their reproducers.

Nothing was committed, pushed or published, and no worktree was created. No
other crate was touched. Formatting used `cargo fmt -p stratum-node-config`
only. All changes are uncommitted in the working tree:

- modified: `src/edit.rs`, `src/config.rs`, `src/document.rs`, `src/error.rs`
  and `tests/review_fixes.rs`;
- new: `tests/list_edit_properties.rs` and
  `tests/list_edit_properties.proptest-regressions` (proptest's recorded
  failing seeds, which it replays first).

This was the second round of defects in the same feature, so the list editor
was redesigned around one stated model rather than patched case by case. A
property test checks the model.

## 1. The model

`edit_array` in `src/edit.rs` is now three steps. `ArrayLayout::parse`
splits the old array into owned pieces. `ArrayLayout::render` builds a
**fresh** `toml_edit::Array` for the new list. The old array's own outer
decoration is then copied onto it. Building a fresh array removes the C2.1
cause: `Array::clear()` kept `trailing` and `trailing_comma`, which were
then copied again.

### Ownership (parse)

- **An element owns:**
  - its **head**: every line between the end of the previous element's line
    (or the `[` line) and the element itself. This is the comment lines
    above it plus its indentation.
  - the text between its value and its comma, verbatim.
  - its **tail**: the rest of its own line after the comma, up to and
    including the newline. This is the comment ending that line.
- **When elements share a line**, the comment that ends it belongs to the
  last of them.
- **The array owns:**
  - the rest of the `[` line (a comment on it);
  - everything after the last element's line up to `]` (comment lines
    before the closing bracket);
  - its decoration outside the brackets (a comment after `]`).
- **In an empty array**, the first line inside the brackets counts as the
  `[` line and the rest as the closing part. Every comment is the array's.
- **Line starts.** Every head and the closing part record whether they began
  a line in the old text.

### Matching

- Old and new elements are matched by value. Each new element takes the
  **first unmatched** old element with the same string. The lookup is a
  `HashMap<&str, VecDeque<&Element>>`, linear in the list lengths.
- Myers (`similar::capture_diff_slices`) is no longer used for arrays.
  Under Myers only `Equal` runs survived, so a moved element counted as a
  deletion plus an insertion and lost its comments (C2.3). Matching inside
  the array editor is now linear. `similar` is still used for the unified
  diff (`TextDiff::from_lines`, Myers with no deadline over at most the
  bounded document text), whose cost was not changed, so dependencies are
  unchanged.
- Old non-string elements (possible only in an invalid base) never match, so
  they are removed.

### Rendering

- **Survivors** keep their value (its original representation), head,
  before-comma text and tail, exactly once.
- **Removed elements** take all of their owned text with them.
- **New elements** own nothing:
  - in a multiline array they get a line of their own at the existing
    indentation, ending in a newline;
  - in a single-line array they get the spacing of their position.
- **One line-start rule.** A head or closing part that began a line still
  begins one. If the text before it no longer ends a line, a newline is
  inserted first. This is the single fix for C2.2 (both forms), for the
  opening-line variant, and for clearing an array whose first element sat
  on the `[` line. The property test found that last case.
- **Whitespace-only heads.**
  - If the element now starts a line: an element that began a line keeps
    its own indentation; one that did not gets the array's indentation.
  - If it now shares a line: a head that began a line starts a new line;
    one that did not gets the **spacing of its position**. This is the old
    array's spacing at that position, else the spacing of its last
    position after the first, else none for the first and one space for
    the rest.
  - Spacing belongs to the position, not the element. So an unchanged list
    rebuilds byte for byte, and appending to `[ "A",\t"B" ]` gives
    `[ "A",\t"B",\t"C" ]`.
- **Commas.**
  - The trailing comma is kept.
  - Filling an empty multiline array adds one.
  - Clearing removes it, and writes `[]` when only whitespace would remain
    between the brackets.
- **Unchanged list.** `preview` still returns the base bytes when nothing
  changes. The rebuild itself is also byte-identical for an unchanged list,
  checked by unit tests (section 4). No early return hides this.

### Where the policy is stated

- **Callers:** a new `# Editing a list` section in the rustdoc of `preview`.
- **Implementers:** the doc comment on the private `edit_array`.
- The old text "clearing … keeps a comment" was misleading (C2.4) and has
  been replaced. The new text says the list's own comments are kept, and a
  removed element's comments go with it.

## 2. Findings, verdicts and regression tests

All reviewer reproducers are named tests in `tests/review_fixes.rs` (section
"Round 2, C2"):

- Each goes through the public `preview` on `backup.age_recipients`, with
  short placeholder values.
- The helper `edit_array_text` asserts three things: the text outside the
  array is unchanged, the edited text parses, and it holds exactly the
  requested values.
- Each test then asserts the full array text.

### Pre-fix run

The run was recorded before any source change. Command:
`cargo test -p stratum-node-config --test review_fixes c2_`. Result:
`3 passed; 10 failed`.

| Test | Finding | Pre-fix result (got) |
|---|---|---|
| `c2_1_filling_an_empty_array_keeps_its_comments_once` | C2.1 | FAILED: `[ # opening\n "X"\n # closing\n # opening\n # closing\n]` |
| `c2_1_filling_an_empty_single_line_array` | C2.1 (whitespace form, found while writing tests) | FAILED: `[ ]` filled gave `["X"  ]` |
| `c2_2_removing_an_element_keeps_a_following_head_on_its_own_line` | C2.2a | FAILED: `["A",# C head\n"C",\n]` |
| `c2_2_removing_an_element_keeps_the_closing_comment_on_its_own_line` | C2.2b | FAILED: `["A",# closing\n]` |
| `c2_2_removing_the_first_element_keeps_the_next_head_off_the_opening_line` | C2.2, `[`-line variant | FAILED: `[# B head\n"B"]` |
| `c2_2_a_second_edit_does_not_remove_a_misattached_comment` | C2.2, follow-on ("a subsequent edit can remove it with A") | FAILED: `["C",\n]`, so `# C head` was lost on the second edit |
| `c2_3_reordering_moves_each_element_with_its_comments` | C2.3 | FAILED: `[\n "B",\n "A", # aa\n]` |
| `c2_3_reordering_moves_head_comments_too` | C2.3, head lines | FAILED: `# about B` lost |
| `c2_3_duplicates_match_the_first_unmatched_occurrence` | matching rule | FAILED: `# first` lost |
| `c2_4_clearing_removes_element_comments_with_their_elements` | C2.4 | passed (behaviour kept; see below) |
| `c2_4_clearing_keeps_the_array_comments` | C2.4 companion | passed |
| `c2_5_unchanged_list_is_byte_identical` | C2.5 | passed (`preview` already returned the base) |
| `c2_5_single_line_spacing_is_positional` | C2.5, nearby case from the checker | FAILED: `["A", "B", "C" ]` |

The property test also failed on the old code. Its reported case (shrinking
stopped at proptest's 8192-iteration limit) was a reorder that dropped a
moved element's comment.

### Verdicts

- **C2.1, filling an empty array duplicates comments: fixed.** Fill builds a
  fresh array: the opening part goes before the new elements and the closing
  part after them, once each. `[ # opening\n # closing\n]` filled with `X`
  gives `[ # opening\n "X",\n # closing\n]`.
- **C2.2, deleting an element misattaches comments: fixed.** The line-start
  rule applies to heads and to the closing part.
  - Reproducer a gives `["A",\n# C head\n"C",\n]`.
  - Reproducer b gives `["A",\n# closing\n]`.
  - A second edit removing A keeps `# C head` with C:
    `[\n# C head\n"C",\n]`.
- **C2.3, reordering loses moved elements' comments: fixed.** Matching is
  by value, first unmatched occurrence.
  - The reproducer gives `[\n "B", # bb\n "A", # aa\n]`.
  - Head comments move too.
  - Of two equal values, the earlier keeps its comments.
- **C2.4, clearing drops every comment: behaviour kept, documentation
  corrected.** `# only comment` sits on A's line, so under the stated model
  it belongs to A. Clearing removes A, and the comment goes with it. The
  output stays `[]`. The previous doc ("clearing … keeps a comment") implied
  otherwise and has been rewritten. The companion test shows the array's own
  comments survive clearing:
  `[ # opening\n "A", # aa\n # closing\n]` cleared gives
  `[ # opening\n # closing\n]`.
- **C2.5, unchanged list reformats: not reproducible as stated (as the
  checker found); the nearby changed-list case is fixed.**
  - An unchanged list was and is byte-identical through `preview`.
  - The rebuild itself is now byte-identical too (unit tests, section 4).
  - The checker's nearby case was a changed single-line list losing its
    spacing. It now keeps positional spacing:
    - appending gives `[ "A",\t"B",\t"C" ]`;
    - a reorder gives `[ "B",\t"A" ]`.
  - **Behaviour change:** this replaces the documented round-1 rule, under
    which a single-line survivor's whitespace was re-derived from its
    position (one space). For arrays written with single spaces the output
    is unchanged. The existing `p3_2_single_line_arrays_stay_single_line`
    test passes unchanged.
- **C2 resources (Myers quadratic, size check after building): partly
  addressed.** Array matching is now linear, which removes the
  quadratic-time path inside the editor. The unified diff of the whole text
  still uses Myers without a deadline, and its cost was not changed. The 256 KiB check still runs on the
  built text, after `doc.to_string()`. The input is itself bounded at
  256 KiB before parsing, so the built text is bounded by that plus the
  requested values. This was not changed and was not measured.

The 11 earlier P3.2 tests all pass with **unchanged expected strings**.

## 3. The property test

`tests/list_edit_properties.rs`, `list_edits_keep_every_comment_with_its_owner`,
2048 cases per run.

**Generation, from a model independent of the crate.**

- **Values** come from the alphabet `v0` to `v4`, so duplicates are common.
- **Layout.** Either single-line (no comments inside, including `[]`) or
  multiline, indented with two spaces, four spaces or a tab.
- **Per element:**
  - 0 to 2 head comment lines;
  - an optional comment ending its line;
  - an optional "shares a line with the previous element (or the `[`)" flag.
    It is allowed only when the previous line has no comment and the element
    has no heads, so the generated TOML is well formed.
- **Array level.** An optional `[`-line comment, 0 to 2 comment lines before
  `]`, the trailing comma on or off, and an optional comment after `]`.
  About a fifth of the arrays are empty.
- **Comment tokens** are unique (`# c17`) and can never look like a value.
  The model records who owns each one.

**Edits.** Two random edits are chained. The second is applied to the
output of the first. Each edit is one of: insert at a random position,
remove one, `prop_shuffle` (reorder), clear, replace one, a random
subsequence reordered (remove plus reorder), an arbitrary new list (which is
the fill case when the array is empty), or the unchanged list. The expected
ownership after an edit comes from the model: the k-th occurrence of a value
takes the k-th old occurrence's comments. The second edit is judged against
the ownership carried through the first, which catches drift: a comment
that moves to another element on one edit and is removed with it on the
next.

**Assertions,** checked on the base and after each edit:

1. The text before the array is unchanged. The document parses, and the
   array holds exactly the requested values in order.
2. **Exactly once.** The set of comment tokens in the text equals the
   expected set: every token owned by a survivor plus the array's own
   tokens, each exactly once. So a removed element's tokens are absent,
   and nothing is duplicated.
3. **No merging.** Every comment is exactly one well-formed token, so two
   comments merged onto one line fail.
4. Values appear in the text in the requested order.
5. **Tail.** A survivor's own-line comment is on that survivor's line, and
   the survivor is the last value on it. An element with no tail that ends
   its line has no comment there, apart from the one after `]`. So no
   comment can sit on another element's value line.
6. **Head.** The run of comment-only lines directly above an element's line
   is exactly its head comments, in order. An element with head comments
   always starts its line.
7. **Opening.** The `[`-line comment is on the `[` line, with no value on
   it.
8. **Closing.** The run of comment-only lines directly above `]` is exactly
   the array's closing comments, in order.
9. **Outer.** The comment after `]` is on the `]` line.
10. **Unchanged.** An unchanged list leaves the text byte-identical.

**Strength checks.**

- A 60,000-case run (release build) passed.
- **Mutation check:** disabling the line-start rule made the test fail at
  once, on "heads of v3". The file was then restored from a byte copy.

## 4. Unit tests added in `src/edit.rs`

- **`unchanged_list_is_rebuilt_byte_for_byte`.** The rebuild path, not the
  `preview` short-circuit, reproduces eight inputs exactly. They include
  `[ "A",\t"B" ]` (C2.5 as the reviewer wrote it), empty forms, the C2.2
  input, blank lines and a comment before a comma.
- **`any_layout_rebuilds_unchanged_and_edits_to_valid_toml`** (proptest,
  4096 cases). Arrays have arbitrary gaps before each value, between each
  value and its comma, and before `]`: nothing, spaces, tabs, newlines,
  blank lines and comments in both positions. Each array must rebuild
  byte-identically for its own list. For a random new list, the result
  must parse and hold exactly that list.

## 5. The three lows (C3b)

- **`error.rs`: `ValidationErrors::from_non_empty`. Real; fixed.** It is
  replaced by `pub(crate) fn one(ValidationError)` and
  `pub(crate) fn from_vec(Vec<ValidationError>) -> Option<Self>`. An empty
  list can no longer be built in any build profile. All four callers in
  `document.rs` were updated.
- **`config.rs`: `Lookup::u32`. Real; fixed.**
  - A non-integer is `WrongType` ("expected an integer").
  - An integer outside `u32` is now `OutOfRange` ("must be between 0 and
    4294967295").
  - Unit tests: `integer_outside_u32_is_out_of_range` (-1 and 2^32, plus the
    upper bound accepted) and `non_integer_is_wrong_type`.
- **`config.rs`: `Lookup::get`. Real; fixed.**
  - An unknown path stays `UnknownKey`.
  - The value list's length is checked once, in `Lookup::new`
    (`Option`), when `Config::from_values` builds it. A list without exactly
    one value per field is an internal invariant violation, so it fails an
    `expect` with a reason, documented under `# Panics`.
  - The workspace lint `panic_in_result_fn` rules out an `assert!` in that
    function, which is why the check is `expect` on the constructor.
  - **Related bug fixed in `document.rs`.** `from_toml` built the slice with
    `.flatten()`, which would *shift* later indices if a value were missing.
    It now collects into `Option<Vec<Value>>` and `expect`s with a reason.
    A missing value is unreachable, because analysis records an error for
    every missing value and `from_toml` returns those first.
  - Unit tests: `unknown_path_is_unknown_key`,
    `short_value_list_is_a_bug_not_an_unknown_key` (`should_panic`) and
    `defaults_build_a_config`.
- **`seed.rs`: no defect found.** The reviewer asked for a
  parse-and-validate round-trip test. One already exists:
  `tests/schema.rs::seed_parses_validates_and_equals_the_defaults`. No
  change.
- **`lib.rs`: no low was raised.** Its items were public-API decisions,
  below.

**Public-API decisions, left for the lead (not changed):**

- **`Value` re-export.** `Value` is already `#[non_exhaustive]` in
  `value.rs`.
- **`MAX_DOCUMENT_BYTES`** as a public constant.
- **The `Serialize` implementations** on the error types.
- **The error constructors** staying crate-internal.

## 6. API changes

- **No public signature changes.** Every changed signature is `pub(crate)`
  or private: `ValidationErrors::{one, from_vec}` replace `from_non_empty`,
  `Lookup::new` is new, and `edit_array` keeps its signature.
- **Observable behaviour changes,** all through `preview` text or error
  kinds:
  - list edits follow the model in section 1;
  - single-line spacing is positional (section 2, C2.5);
  - filling an empty multiline array adds a trailing comma;
  - `Config::from_values` reports an out-of-`u32` integer as `OutOfRange`
    instead of `WrongType`. This is reachable only if validation let such a
    value through, which its range rules prevent.

## 7. Gates (run from the workspace root, after the last source change)

| Gate | Result |
|---|---|
| `cargo fmt -p stratum-node-config -- --check` | exit 0, no output |
| `cargo clippy -p stratum-node-config --all-targets -- -D warnings` | exit 0, no warnings |
| `cargo test -p stratum-node-config` | exit 0. Suites: unit 12, `list_edit_properties` 1, `preview` 20, `properties` 4, `public_hash` 7, `review_fixes` 37, `schema` 8, `size_limit` 4, `validation` 26, doctests 14. 133 passed, 0 failed |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-node-config --no-deps` | exit 0, no warnings |
| `cargo package -p stratum-node-config --allow-dirty` | exit 0: "Packaged 28 files, 266.9KiB (76.8KiB compressed)", verify build finished |
