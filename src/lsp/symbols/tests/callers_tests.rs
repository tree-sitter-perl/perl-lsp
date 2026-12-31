//! What a sub's callers pass it, in hover and completion
//! (`docs/adr/callers-types.md`).

use super::*;
use crate::index::module_index::ModuleIndex;

const BUG: &str = "package Bug;
sub new { my ($class, $id) = @_; return bless { id => $id }, $class }
sub title { return 'crash' }
1;
";
const TASK: &str = "package Task;
sub new { return bless {}, shift }
sub due { return 'today' }
1;
";

fn path(name: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(format!("/fake/{name}"))
}

fn parsed(name: &str, src: &str) -> FileAnalysis {
    let mut fa = parse_analysis(src);
    fa.set_origin(Some(&path(name)));
    fa
}

/// The project's `files`, each held as built.
fn project(files: &[(&str, &str)]) -> ModuleIndex {
    let idx = ModuleIndex::new_for_test();
    for (name, src) in files {
        idx.register_workspace_resident(path(name), std::sync::Arc::new(parsed(name, src)));
    }
    idx
}

/// `src` without its `^`, and where that stood.
fn cursor(src: &str) -> (String, Position) {
    let at = src.find('^').expect("a cursor");
    let before = &src[..at];
    let line = before.matches('\n').count() as u32;
    let character = (at - before.rfind('\n').map_or(0, |i| i + 1)) as u32;
    (src.replacen('^', "", 1), Position { line, character })
}

/// The type hover shows for the variable after the `^` of `src`, the file
/// `name` of a project that holds `files` beside it.
fn shown(name: &str, src: &str, files: &[(&str, &str)]) -> Option<String> {
    let (src, at) = cursor(src);
    let files: Vec<_> = files.iter().copied().chain([(name, src.as_str())]).collect();
    let idx = project(&files);
    let point = tree_sitter::Point::new(at.line as usize, at.character as usize + 1);
    let hover = parsed(name, &src).hover_info(point, &src, Some(&idx))?;
    hover.lines().find_map(|l| Some(l.strip_prefix("*type: ")?.strip_suffix('*')?.to_string()))
}

/// The labels offered at the `^` of `src`, sorted.
fn offered(name: &str, src: &str, files: &[(&str, &str)]) -> Vec<String> {
    let (src, at) = cursor(src);
    let files: Vec<_> = files.iter().copied().chain([(name, src.as_str())]).collect();
    let idx = project(&files);
    let tree = crate::build::builder::create_parser().parse(&src, None).unwrap();
    let mut labels: Vec<String> =
        completion_items_for_test(&parsed(name, &src), &tree, &src, at, &idx, None).into_iter().map(|i| i.label).collect();
    labels.sort();
    labels
}

#[test]
fn a_parameter_shows_what_the_projects_calls_pass() {
    let calls = ("main.pl", "use View; use Bug;\nView::show(Bug->new(1), 3);\n");
    let view = |cursor: &str| format!("package View;\nsub show {{ my ({cursor}) = @_; return 1 }}\n1;\n");
    let files = [("Bug.pm", BUG), calls];
    assert_eq!(shown("View.pm", &view("^$bug, $n"), &files).as_deref(), Some("Bug|…"));
    assert_eq!(shown("View.pm", &view("$bug, ^$n"), &files).as_deref(), Some("Numeric|…"));
    assert_eq!(shown("View.pm", &view("$bug, $n, ^$more"), &files), None, "no call passes a third");
}

#[test]
fn each_caller_adds_what_it_passes() {
    let files = [
        ("Bug.pm", BUG),
        ("Task.pm", TASK),
        ("a.pl", "use View; use Bug;\nView::show(Bug->new(1));\n"),
        ("b.pl", "use View; use Task;\nView::show(Task->new);\n"),
    ];
    let view = "package View;\nsub show { my ($it) = @_; return ^$it }\n1;\n";
    assert_eq!(shown("View.pm", view, &files).as_deref(), Some("Bug|Task|…"));
}

/// The sub's own file calls it too, as it stands in the editor.
/// A question reads 500 calls: with that many before it, the call that passes
/// a number is not read.
#[test]
fn a_question_reads_500_calls() {
    let view = "package View;\nsub show { my ($it) = @_; return ^$it }\n1;\n";
    let after = |calls: usize| {
        let first = format!("use View;\n{}", "View::show(qr{x});\n".repeat(calls));
        shown("View.pm", view, &[("a.pl", &first), ("b.pl", "use View;\nView::show(3);\n")])
    };
    assert_eq!(after(499).as_deref(), Some("Numeric|Regexp|…"));
    assert_eq!(after(500).as_deref(), Some("Regexp|…"));
}

/// Of what each call passes, only what the value asked about turns on is
/// typed: `$name` waits for the second argument through a call of its own, and
/// `$self` is the object the method is found on, whoever calls it.
#[test]
fn a_question_types_only_the_arguments_its_value_turns_on() {
    let view = |cursor: &str| {
        let body = "my ($self, $bug, $n) = @_;\nmy $name = $bug->title;\nmy $item = $self->{item};\nreturn 1";
        format!("package View;\nsub new {{ return bless {{}}, shift }}\nsub show {{ {} }}\n1;\n", body.replacen(cursor, &format!("^{cursor}"), 1))
    };
    let files = [("Bug.pm", BUG), ("a.pl", "use View; use Bug;\nmy $v = View->new; $v->show(Bug->new(1), 3); $v->show(Bug->new(2), 4);\n")];
    let asked = |cursor: &str| crate::util::ghost_stats::counted("callers.arguments_typed", || shown("View.pm", &view(cursor), &files));
    assert_eq!(asked("$n)"), (Some("Numeric|…".into()), 2));
    assert_eq!(asked("$name"), (Some("'crash'|…".into()), 2));
    assert_eq!(asked("$item"), (None, 0));
}

/// What a call passes is worked out once, for every later question about the
/// sub, until a file of the project changes.
#[test]
fn what_calls_pass_is_kept_until_a_file_changes() {
    let (view, at) = cursor("package View;\nsub show { my (^$bug) = @_; return 1 }\nsub twice { show(5) }\n1;\n");
    let point = tree_sitter::Point::new(at.line as usize, at.character as usize + 1);
    let files = [("Bug.pm", BUG), ("View.pm", &view), ("a.pl", "use View; use Bug;\nView::show(Bug->new(1));\n")];
    let (idx, _) = crate::util::ghost_stats::counted("callers.arguments_typed", || project(&files));
    let asked = || {
        let hover = || parsed("View.pm", &view).hover_info(point, &view, Some(&idx)).unwrap();
        let (hover, typed) = crate::util::ghost_stats::counted("callers.arguments_typed", hover);
        (hover.lines().last().unwrap().to_string(), typed)
    };
    assert_eq!(asked(), ("*type: Numeric|Bug|…*".into(), 2));
    assert_eq!(asked(), ("*type: Numeric|Bug|…*".into(), 0));
    idx.register_workspace_resident(path("a.pl"), std::sync::Arc::new(parsed("a.pl", "use View;\nView::show(qr{x});\n")));
    assert_eq!(asked(), ("*type: Numeric|Regexp|…*".into(), 2));
}

#[test]
fn a_call_in_the_same_file_counts() {
    let src = "package View;\nsub show { my (^$n) = @_; return 1 }\nsub run { show('top') }\n1;\n";
    assert_eq!(shown("View.pm", src, &[]).as_deref(), Some("'top'|…"));
}

/// Another class's method of the same name is another method, and an object
/// of a class below runs the one it inherits.
#[test]
fn a_method_hears_only_the_calls_that_run_it() {
    let files = [
        ("Task.pm", TASK),
        ("Kid.pm", "package Kid;\nuse parent 'Base';\n1;\n"),
        ("Other.pm", "package Other;\nsub new { bless {}, shift }\nsub add { my ($self, $x) = @_; return 1 }\n1;\n"),
        ("a.pl", "use Kid; use Other; use Task;\nmy $kid = Kid->new; $kid->add(Task->new);\nmy $other = Other->new; $other->add('text');\n"),
    ];
    let base = "package Base;\nsub new { return bless {}, shift }\nsub add { my ($self, ^$x) = @_; return 1 }\n1;\n";
    assert_eq!(shown("Base.pm", base, &files).as_deref(), Some("Task|…"));
}

/// A name taken without a call passes nothing, and past a list no place is
/// known.
#[test]
fn what_is_no_argument_is_not_counted() {
    let files = [("a.pl", "use View;\nmy $f = \\&View::show; my $has = defined &View::show;\nmy @l = split /,/, 'a,b'; View::show(@l, 3);\n")];
    let view = |cursor: &str| format!("package View;\nsub show {{ my ({cursor}) = @_; return 1 }}\n1;\n");
    assert_eq!(shown("View.pm", &view("^$a, $b"), &files), None);
    assert_eq!(shown("View.pm", &view("$a, ^$b"), &files), None);
}

/// What the body itself knows stands: callers are asked for the rest.
#[test]
fn a_value_the_body_types_is_not_the_callers() {
    let files = [("a.pl", "use View;\nView::show('text');\n")];
    let view = "package View;\nsub show { my ($n) = @_; $n = 4; return ^$n }\n1;\n";
    assert_eq!(shown("View.pm", view, &files).as_deref(), Some("Numeric"));
}

#[test]
fn an_object_the_callers_pass_completes() {
    let files = [("Bug.pm", BUG), ("a.pl", "use View; use Bug;\nView::show(Bug->new(1));\n")];
    let labels = offered("View.pm", "package View;\nsub show { my ($bug) = @_; $bug->^; }\n1;\n", &files);
    assert_eq!(labels, ["new", "title"]);
}

#[test]
fn a_hash_the_callers_pass_completes_its_keys() {
    let files = [("a.pl", "use View;\nView::show({ colour => 'red', depth => 2 });\n")];
    let labels = offered("View.pm", "package View;\nsub show { my ($o) = @_; print $o->{width}; $o->{^}; }\n1;\n", &files);
    assert_eq!(labels, ["colour", "depth", "width"]);
}

/// `$bug->nope` dies where a `Bug` is passed, and other callers may pass
/// something else: a check says nothing.
#[test]
fn no_check_rests_on_what_callers_pass() {
    let view = "package View;\nuse strict;\nsub show { my ($bug) = @_; return $bug->nope }\n1;\n";
    let idx = project(&[("Bug.pm", BUG), ("View.pm", view), ("a.pl", "use View; use Bug;\nView::show(Bug->new(1));\n")]);
    let on = DiagnosticOptions::default();
    let found: Vec<String> = collect_diagnostics(&parsed("View.pm", view), &idx, on).into_iter().map(|d| d.message).collect();
    assert_eq!(found, Vec::<String>::new());
}

/// Every script's package is `main`: a helper one of them calls is its own,
/// read off what each file stored.
#[test]
fn a_scripts_helper_is_its_own() {
    let script = |class: &str, word: &str| {
        format!("use {class}; use View;\nsub make {{ return {class}->new }}\nmy $it = make(); View::show($it, '{word}');\n")
    };
    let (a, b) = (script("Bug", "a"), script("Task", "b"));
    let files = [("Bug.pm", BUG), ("Task.pm", TASK), ("a.pl", a.as_str()), ("b.pl", b.as_str())];
    let view = "package View;\nsub show { my (^$it, $w) = @_; return 1 }\n1;\n";
    assert_eq!(shown("View.pm", view, &files).as_deref(), Some("Bug|Task|…"));
    let bug = BUG.replace("sub title {", "sub close { my ($self, ^$why) = @_; return 1 }\nsub title {");
    let closes = "use Bug;\nsub make { return Bug->new(1) }\nmake()->close('fixed');\n";
    let ends = "use Task;\nsub make { return Task->new }\nmake()->close('late');\n";
    assert_eq!(shown("Bug.pm", &bug, &[("Task.pm", TASK), ("a.pl", closes), ("b.pl", ends)]).as_deref(), Some("'fixed'|…"));
}

/// A file a script runs with `do` fills the script's `main`.
#[test]
fn a_helper_of_a_loaded_file_is_the_scripts() {
    let bug = BUG.replace("sub title {", "sub close { my ($self, ^$why) = @_; return 1 }\nsub title {");
    let files = [
        ("lib.pl", "use Bug;\nsub make { return Bug->new(1) }\n1;\n"),
        ("a.pl", "do './lib.pl';\nmake()->close('fixed');\n"),
    ];
    assert_eq!(shown("Bug.pm", &bug, &files).as_deref(), Some("'fixed'|…"));
}

/// `sub show` is what `src` (after its `use` lines) runs without naming it.
fn view_with(params: &str, rest: &str) -> String {
    format!("package View;\nuse Bug;\nsub show {{ my ({params}) = @_; return 1 }}\n{rest}\n1;\n")
}

#[test]
fn a_call_through_a_value_counts() {
    let bug = [("Bug.pm", BUG)];
    let runs = |params: &str, rest: &str| shown("View.pm", &view_with(params, rest), &bug);
    assert_eq!(runs("^$it", "my $f = \\&show; $f->(Bug->new(1));").as_deref(), Some("Bug|…"));
    assert_eq!(runs("^$it", "my %do = (show => \\&show); $do{show}->(Bug->new(1));").as_deref(), Some("Bug|…"));
    assert_eq!(runs("$it, ^$n", "my $f = \\&show; Bug->new(1)->$f(7);").as_deref(), Some("Numeric|…"));
    assert_eq!(runs("^$it, $n", "my $f = \\&show; Bug->new(1)->$f(7);").as_deref(), Some("Bug|…"));
    assert_eq!(runs("^$it", "sub other { return 2 }\nmy $f = \\&other; $f->(Bug->new(1));"), None, "another sub's call");
}

/// What holds the sub may be put in an object or handed back by a sub, and
/// read where another variable names it.
#[test]
fn a_sub_kept_in_an_object_or_returned_is_heard() {
    let bug = [("Bug.pm", BUG)];
    let runs = |rest: &str| shown("View.pm", &view_with("$x, ^$it", rest), &bug);
    let kept = "sub new { my $self = bless {}, shift; $self->{cb} = \\&show; return $self }\nsub go { my $self = shift; $self->{cb}->(1, Bug->new(1)) }";
    assert_eq!(runs(kept).as_deref(), Some("Bug|…"));
    assert_eq!(runs("sub pick { return \\&show }\nmy $f = pick(); $f->(1, Bug->new(1));").as_deref(), Some("Bug|…"));
    let table = "sub table { return { show => \\&show, hide => sub { 1 } } }\nsub go { my ($self, $name) = @_; my $all = table(); $all->{$name}->(1, Bug->new(1)) }";
    assert_eq!(runs(table).as_deref(), Some("Bug|…"));
    assert_eq!(runs("my @each = (\\&show); $_->(1, Bug->new(1)) for @each;").as_deref(), Some("Bug|…"));
    assert_eq!(runs("my @each = (\\&show); for my $f (@each) { my $g = $f || next; $g->(1, Bug->new(1)) }").as_deref(), Some("Bug|…"));
}

#[test]
fn a_sub_with_no_name_hears_the_calls_of_what_holds_it() {
    let src = "use Bug;\nmy $f = sub { my (^$it) = @_; return 1 };\n$f->(Bug->new(1));\n";
    assert_eq!(shown("a.pl", src, &[("Bug.pm", BUG)]).as_deref(), Some("Bug|…"));
}

/// The callee's body says what a callback is passed, in whichever file it is.
#[test]
fn a_callback_hears_what_the_sub_it_is_passed_to_passes() {
    let each = ("Each.pm", "package Each;\nuse Bug;\nsub each_bug { my ($n, $cb) = @_; return $cb->(Bug->new(1), $n) }\n1;\n");
    let files = [("Bug.pm", BUG), each];
    let named = |params: &str| view_with(params, "Each::each_bug(7, \\&show);");
    assert_eq!(shown("View.pm", &named("^$bug, $n"), &files).as_deref(), Some("Bug|…"));
    assert_eq!(shown("View.pm", &named("$bug, ^$n"), &files).as_deref(), Some("Numeric|…"));
    let unnamed = "use Each;\nEach::each_bug('x', sub { my ($bug, ^$n) = @_; return 1 });\n";
    assert_eq!(shown("a.pl", unnamed, &files).as_deref(), Some("'x'|…"));
}

/// A file that takes the sub as a value and hands it over counts for a sub
/// another file declares.
#[test]
fn a_sub_taken_in_another_file_is_heard() {
    let files = [("Bug.pm", BUG), ("a.pl", "use View; use Bug;\nmy $f = \\&View::show;\n$f->(Bug->new(1));\n")];
    assert_eq!(shown("View.pm", &view_with("^$it", ""), &files).as_deref(), Some("Bug|…"));
}

/// `&show;` and `goto &show` run `show` on the `@_` they are written in.
#[test]
fn a_sub_run_on_its_callers_arguments_hears_that_callers_callers() {
    let files = [("Bug.pm", BUG)];
    let runs = |rest: &str| shown("View.pm", &view_with("^$it", rest), &files);
    assert_eq!(runs("sub outer { my ($x) = @_; &show; }\nouter(Bug->new(1));").as_deref(), Some("Bug|…"));
    assert_eq!(runs("sub outer { my ($x) = @_; goto &show; }\nouter(Bug->new(1));").as_deref(), Some("Bug|…"));
    assert_eq!(runs("sub outer { shift; goto &show; }\nouter(7, Bug->new(1));").as_deref(), Some("Bug|…"));
    assert_eq!(runs("sub outer { @_ = (Bug->new(1)); goto &show; }").as_deref(), Some("Bug|…"));
}

/// A handler hears what its event is fired with, past what the framework
/// passes itself.
#[test]
fn an_event_handler_hears_what_the_event_is_fired_with() {
    let fires = ("Fire.pm", "package Fire;\nuse Mojo::Base 'Feed';\nuse Bug;\nsub go { my $self = shift; $self->emit(ready => Bug->new(1)) }\n1;\n");
    let files = [("Bug.pm", BUG), ("Mojo/EventEmitter.pm", "package Mojo::EventEmitter;\nsub on { }\nsub emit { }\n1;\n"), fires];
    let feed = |rest: &str| format!("package Feed;\nuse Mojo::Base 'Mojo::EventEmitter';\nuse Bug;\n{rest}\nsub fire {{ my $self = shift; $self->emit(ready => Bug->new(1)) }}\n1;\n");
    let unnamed = feed("sub setup { my $self = shift; $self->on(ready => sub { my ($e, ^$bug) = @_; return 1 }) }");
    assert_eq!(shown("Feed.pm", &unnamed, &files).as_deref(), Some("Bug|…"));
    let named = feed("sub setup { my $self = shift; $self->on(ready => \\&ready) }\nsub ready { my ($e, ^$bug) = @_; return 1 }");
    assert_eq!(shown("Feed.pm", &named, &files).as_deref(), Some("Bug|…"));
}

/// A job is run with the list it was queued with, wherever it was queued.
#[test]
fn a_task_hears_what_it_is_queued_with() {
    let minion = ("Minion.pm", "package Minion;\nsub new { return bless {}, shift }\nsub add_task { }\nsub enqueue { }\n1;\n");
    let queues = ("Queue.pm", "package Queue;\nuse Minion; use Bug;\nsub go { my $m = Minion->new; $m->enqueue(mail => [Bug->new(1), 7]) }\n1;\n");
    let files = [("Bug.pm", BUG), minion, queues];
    let tasks = |params: &str| format!("package Tasks;\nuse Minion;\nsub setup {{ my $m = Minion->new; $m->add_task(mail => \\&mail) }}\nsub mail {{ my ({params}) = @_; return 1 }}\n1;\n");
    assert_eq!(shown("Tasks.pm", &tasks("$job, ^$bug, $n"), &files).as_deref(), Some("Bug|…"));
    assert_eq!(shown("Tasks.pm", &tasks("$job, $bug, ^$n"), &files).as_deref(), Some("Numeric|…"));
}

/// What runs beside a method is passed what the method is, and what runs in
/// its place is passed the method first.
#[test]
fn a_wrapper_hears_the_calls_of_the_method() {
    let files = [("Bug.pm", BUG), ("a.pl", "use Desk; use Bug;\nDesk->new->take(Bug->new(1));\n")];
    let desk = |with: &str| format!("package Desk;\nuse Moo;\nsub take {{ return 1 }}\n{with}\n1;\n");
    let before = desk("before take => sub { my ($self, ^$bug) = @_; return };");
    assert_eq!(shown("Desk.pm", &before, &files).as_deref(), Some("Bug|…"));
    let around = desk("around take => sub { my ($orig, $self, ^$bug) = @_; return $self->$orig };");
    assert_eq!(shown("Desk.pm", &around, &files).as_deref(), Some("Bug|…"));
}

/// A route's action is passed a controller, whether or not the project has a
/// class below it.
#[test]
fn an_action_hears_the_controller_where_the_project_has_one_of_its_own() {
    let base = ("Mojolicious/Controller.pm", "package Mojolicious::Controller;\nsub new { my $class = shift; return bless @_ ? {@_} : {}, ref $class || $class }\nsub render { }\n1;\n");
    let own = ("Own.pm", "package Own;\nour @ISA = ('Mojolicious::Controller');\n1;\n");
    let app = "use Mojolicious::Lite;\nget '/' => sub { my (^$c) = @_; $c->render };\n";
    assert_eq!(shown("a.pl", app, &[base, own]).as_deref(), Some("Mojolicious::Controller"));
}
