# The class a test names

`$x->isa('Foo')`, `$x->DOES('Foo')`, `UNIVERSAL::isa($x, 'Foo')`,
`ref $x eq 'Foo'` and `$x isa Foo` each name a class. Perl loads nothing for
one and says nothing when the name is wrong: the test fails, every time.

## Decision

**The name is a reference to the class.** The builder mints a `PackageRef`
on the name with `AccessKind::Test`, at every class test, whatever it tests
and wherever it stands (a `while`, a ternary, a value). Goto-definition,
references, rename and highlight reach it as they reach any class name, and a
file asks for the classes it tests as it asks for the ones it uses. A guard
(`guard_sites`) needs a subject it can narrow; the name does not, so the two
are separate facts.

**`misspelled-class` is about the name, not the object.** What a class test
proves about an object of an unknown or unrelated type is no evidence of a
bug: two classes can meet in a subclass nobody has loaded. What is evidence
is a name that no class has beside a class that nearly has it. The
diagnostic fires where all of these hold:

- the name is qualified, and its namespace is declared (`PPI::Token` for
  `PPI::Token::Subscript`): otherwise the library is most likely not
  installed;
- nothing declares the class, no installed module has the name, and no
  `@ISA` gives it parents;
- a class that is declared differs from it only in case, or shares its first
  part, its last part and its depth (`conventions::nearly_same_name`).

Every condition is asked with the index, at the read. The object's type is
never asked, so an untyped parameter costs nothing.

## What it misses, and what it can get wrong

- A name misspelled in its last part (`Foo::Circel`) has no near class by
  this rule. An edit distance would find it, and would also pair the many
  short names that differ by a letter.
- A class made only at run time (string `eval`, `*{"${class}::new"}`) is not
  seen as declared. Beside a class with nearly its name, it is reported.
- A class whose library is absent while a namespace above it is present
  (`JSON::XS::Boolean` without JSON::XS) can be reported when an installed
  class has nearly its name (`JSON::PP::Boolean`).

The last two are why it is off by default.
