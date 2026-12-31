# What a language gives every class

`new Plain()` constructs a PHP class nobody wrote a constructor for. `$x->can`
runs on any Perl object. No source declares either, so nothing that reads
declarations can find them.

`LanguageConventions::root` (`model/roots.rs`) lists them, one short table a
language. A member lookup asks it last, after every class the asked one
inherits from has missed (`FileAnalysis::root_member`), so a declaration
anywhere in the line wins and no class is given a copy of its own that would
hide its parent's. The answer is `MethodResolution::Root`: a member with
parameters and a description and no place in any file. Hover, signature help,
completion and the missing-method check read it as they read any other answer.
A jump or a rename has nothing to go to and says so.

| | Root class | Members |
|---|---|---|
| PHP | none | the constructor, by constructing only |
| Python | none yet | `__init__` |
| Perl | `UNIVERSAL` | `can`, `isa`, `DOES`, `VERSION`, `import`, `unimport` |
| C++ | none | none |

**How it is reached is part of the member** (`RootReach`). `new Plain()` runs
PHP's implicit constructor, but `$plain->__construct()` and
`parent::__construct()` are errors when nothing in the line declares one, so
only constructing finds it.

**Where the root is a class source can add to**, what it adds is looked for
first: `sub UNIVERSAL::dump` is a method of every class, with a place to jump
to.

**C++ has no entry.** Each class gets its own constructors and inherits none,
so an answer found after the whole line would be the wrong one.

The table is a constant of the language, read by its id, never stored with a
file. Nothing in the solver reads it: a root member states no return type. One
that did would have to join what stored answers are keyed by.

What a framework gives its classes is the plugin's to say (`meta_methods()`),
or better, a real parent class (`docs/adr/plugin-system.md`).
