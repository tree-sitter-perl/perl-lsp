# Type gaps a Jedi comparison found

Ninety-nine small Perl programs were typed by perl-lsp and their Python twins
by Jedi 0.20.2 (2026-12-28, main `e1e9fad5`). perl-lsp gave the exact type in
76, Jedi in 70. This is the list of what perl-lsp got wrong or left open, each
with the work that owns it. The programs were written for the comparison, so
the counts say nothing about how often a shape occurs in real code.

Each program declares `Cart` and `Dog`, two plain classes. "Answer" is what
`--type-at` says for `$p`; "true" is the class Perl puts there.

Array and hash slices (`my @s = @l[1..2]; $s[0]`) have no type either. They
are scheduled for 0.11.1 and are not repeated below.

## In order

### 1. An object filled by a setter

```perl
package Late;
sub new { return bless {}, shift }
sub put { my ($self, $x) = @_; $self->{x} = $x; return }
sub x   { my ($self) = @_; return $self->{x} }

my $l = Late->new;
$l->put(Cart->new);
my $p = $l->x;          # answer: unknown, true: Cart
```

What works today bounds the gap. A setter that stores a value it made itself
(`$self->{x} = Cart->new`), a write from outside (`$l->{x} = Cart->new`) and a
Moo `is => 'rw'` accessor called with a value all answer `Cart|…`. Only a
value that arrives as the setter's argument is lost, also when the constructor
calls the setter and when the setter returns `$self` for chaining.

There are two steps, and the first is useful alone:

- **The class's answer.** `x` answers with what any caller stores: `Cart|…`.
  It is the write of an argument, joined over the callers. Owner: whole
  program.
- **This object's answer.** `$l->put(...)` updates `$l` and no other `Late`,
  so two objects filled with different classes stay apart. Owner: solver
  follow-ups, next to `dispatched-arg-writes` (what a method call writes into
  its arguments). A write from outside on two objects
  (`$l->{x} = Cart->new; $m->{x} = Dog->new;`, answer `Cart|Dog|…`) needs the
  same step.

### 2. What callers pass

```perl
sub show_it { my ($x) = @_; my $p = $x; return }   # answer: unknown, true: Cart
show_it(Cart->new);
```

The body's side of whole program. A Moo attribute with no `isa`, filled by
`->new(x => Cart->new)`, is the same question about a constructor key. Owner:
whole program.

### 3. Named arguments passed on whole

```perl
sub inner { my (%o) = @_; return $o{b} }
sub outer { my (%o) = @_; return inner(%o) }
my $p = outer(a => Dog->new, b => Cart->new);      # answer: Hopefully<Cart|Dog>, true: Cart
```

The keys are known in `outer` and lost on the way into `inner`. A subclass
constructor that calls `$class->SUPER::new(%o)` loses them the same way: an
attribute read answers `Maybe<Cart|Dog>` through the subclass and `Cart`
through the base class. Owner: solver follow-ups.

### 4. Subs that hold a value

```perl
sub maker { my ($x) = @_; return sub { return $x } }
my $p = maker(Cart->new)->();                      # answer: unknown, true: Cart

sub wrap { my ($f) = @_; return sub { return $f->(@_) } }
my $g = wrap(sub { my ($x) = @_; return $x });
my $p2 = $g->(Cart->new);                          # answer: none, true: Cart

sub each_cart { my @l = (Cart->new, Cart->new); return sub { return shift @l } }
my $it = each_cart();
while (my $x = $it->()) { my $p3 = $x }            # answer: Cart|…, true: Cart
```

A returned sub keeps what it captured only when that is fixed: over an outer
`my $c = Cart->new` the answer is `Cart`. Owner: callables
(`callable-values`).

### 5. A number or a flag that picks the branch

```perl
sub nth  { my ($n) = @_; if ($n == 1) { return Cart->new } return Dog->new }
sub pick { my ($f) = @_; if ($f)      { return Cart->new } return Dog->new }
my $p  = nth(1);                                   # answer: Cart|Dog, true: Cart
my $p2 = pick(0);                                  # answer: Cart|Dog, true: Dog
```

The same test on a string (`$m eq 'read'`) already picks. A number needs an
exact numeric value next to the exact string, and a flag needs the truth of
one. Owner: solver follow-ups.

### 6. A name built from strings

```perl
my $m = 'ro' . 'w';
my $p = Holder->new(Cart->new)->$m;                # answer: none, true: Cart

sub run {
    my ($k) = @_;
    my %t = (read => sub { return Cart->new }, write => sub { return Dog->new });
    return $t{$k}->();
}
my $p2 = run('read');                              # answer: none, true: Cart
```

A single name in a variable works, and so does `$t{read}->()`. Joining known
strings must keep its cap on how many strings one value may hold. Owner:
solver follow-ups for the join, callables for the table.

### 7. A list changed by the sub it is passed to

```perl
sub fill { my ($l) = @_; push @$l, Cart->new; return }
my $l = []; fill($l);
my $p = $l->[0];                                   # answer: unknown, true: Cart
```

Item 1 for a list in place of an object. Owner: solver follow-ups.

### 8. Operators a class defines

```perl
package Num;
use overload '+' => sub { return Dog->new };
sub new { return bless {}, shift }

my $p = Num->new + Num->new;                       # answer: Numeric, true: Dog
```

The one wrong answer of the 99, where the rest are missing or too wide. The
operator is a call to the sub in the import list when an operand is an object
whose class overloads it. Owner: solver follow-ups.

### 9. Smaller ones

| Shape | Answer | True | Owner |
|---|---|---|---|
| `my @l = split /,/, 'a,b'; $l[0]` | unknown | `String` | solver follow-ups (`list-context-builtins`) |
| `$x` after `eval { $x = Cart->new; die if …; 1 } or do { $x = Dog->new };` | `Maybe<Cart\|Dog>` | `Cart\|Dog` | solver follow-ups |
| `Auto->new->anything`, with `sub AUTOLOAD { return Cart->new }` | none | `Cart` | `prompt-catch-all-surface.md` |

### Where Jedi does no better

A write through a second name for the same object, the `else` of
`if ($x->isa('Dog'))`, accessors made in a loop (`*{$name} = sub …`), and
calling a sub that branches on a string with one that may be either of two. They are recorded so the next
comparison does not rediscover them.

## The slow cases

The same work timed 29 shapes that grow. Three cost too much and nothing covers
them: `scaling-limits.md` §9.

## Before building one

Turn its program into a test with the answer written out, and check the shape
against real code first: a corpus census that finds the shape rare moves it
down the list.
