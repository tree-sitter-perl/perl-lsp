# ADR: Parametric types — a base applied to arguments

`Box<Widget>` is one type with two readings: its methods are looked up on
`Box`, and what `get` returns is a `Widget`. `InferredType::Parametric` holds
both:

```rust
pub enum ParametricType {
    /// A template or generic instance, peeled from its declared spelling.
    Instance { base: String, args: Vec<InferredType> },
}
```

It is for a language that spells generics. Perl has none: a Perl object that
is there for what it holds is an object holding it
(`docs/adr/object-insides.md`), and a plugin says which classes are such
containers (`containers()`, `docs/adr/plugin-system.md` §A container and what
it holds). It is only *shown* as `ResultSet<Artist>`, by making an `Instance`
for the label.

## Decisions worth keeping

### No flavor for a framework

DBIC's resultset had a flavor of its own here, `ResultSet { base, row }`, with
its methods' returns, its key-taking verbs and the way a source name finds its
class all in core. A class that a framework defines needs none of it: the
object remembers its row, the plugin's Perl reads it back, and core asks the
same questions it asks of any object. A flavor that one library needs is a
missing fact on objects or a missing word in the plugin API.

### The value answers per axis

A consumer never looks at the layout of the value (`if base == "…" { args[0]
}`) nor at the name of the method called. It asks which class dispatches
(`dispatch_class`, `dispatch_ladder`) and what a member reads there
(`DispatchTarget::member_value`), and each kind of value answers for itself. Reading the wrong axis is the bug this
prevents: a resultset's columns are its row's, its methods are its own.

### Arguments are types, not strings

`map<string, Buf<int>>` nests, so `args` is `Vec<InferredType>`. A leaf stays
the spelling it was written as (`int` is not folded to a number): substitution
is `ReturnExpr::ParamOf`'s job, and a specialization is found by the source
text (`docs/adr/cpp-templates.md`).

### Argument-key owners are read at query time

`emit_method_call_arg_keys` binds every method call's pair keys to their call
(`RefBinding::CallArgKey`) and names no owner: the receiver may type only in
another file (`$c->sner_r->search({KEY})`, a helper and a cross-file row
class). `FileAnalysis::deferred_hash_key_owner` reads the owner off the call
with the index in hand: a declared key slot's owner (a column of what a
container holds, or of the receiver's class), else the callee's named input. A
slot names one argument, so a trailing `\%attrs` stays the verb's.

A column's owner is `Bridged`, never `Class`: it is addressable as a condition
key and an accessor, but `$row->{col}` is not a slot of the object.

## Test discipline

`template_instance_tests.rs` pins the shape of an `Instance`: how a spelling is
peeled, matched against a template and substituted into. `dbic_tests.rs` asks
what an editor asks of a DBIC project (what is shown, where goto-definition
goes, what a rename rewrites) and names no internal type.
