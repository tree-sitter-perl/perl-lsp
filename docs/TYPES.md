# Reading and writing types in perl-lsp

## Where types show up

You don’t have to write types to get them. perl-lsp works them out from your code and shows them in three places.

- **Hover** gives the full type of a variable, or what a sub returns.
- **Inlay hints** put a short type in the line: `: String` after a variable, `→ Numeric` after a sub’s name. You only get one where the line doesn’t already say it, so `my $item = Shop::Item->new` has none. A class name in a hint is a link to the class.
- **Completion** uses types to offer the right methods and hash keys.

If hover shows no type, perl-lsp doesn’t know it. “Telling perl-lsp a type” covers what to do then.

## Reading a type

In every example here, the comment is what hover shows for the variable on that line.

### Plain values and objects

```perl
my $item  = Shop::Item->new(name => 'Mug');  # Shop::Item
my $name  = $item->name;                     # String
my $count = $item->count;                    # Numeric
my $mode  = 'read';                          # 'read'
my $big   = $count > 100;                    # Bool
my $re    = qr/mug/i;                        # Regexp
my $cb    = sub { 1 };                       # CodeRef
```

An object’s type is its class, and it may be a child of that class. `Numeric` is any number, whole or not. When perl-lsp knows the exact text of a string it shows the text in quotes, so `'read'` is that one string and `String` is any string.

### Hashes

```perl
my $size = { w => 9, h => 12 };              # { h: Numeric, w: Numeric }
my $box  = { name => $name, at => { x => 1 } };  # { at: { x: Numeric }, name: String }
my $cost = $item->prices;                    # HashRef[Numeric]
```

`{ … }` lists keys perl-lsp knows. `HashRef[Numeric]` means any keys, each holding a number, and plain `HashRef` means a hash it knows nothing more about. A `%hash` and a reference to one are written the same way.

A long type is cut to fit. Hover shows up to four keys, then `…`, and writes a deeply nested hash as `{…}`. An inlay hint shows the keys without their types: `{ h, w }`.

### Arrays

```perl
my $tags = $item->tags;                      # ArrayRef[String]
my $pair = ['Mug', 3];                       # Sequence<'Mug', Numeric>
my @args = ('add', map { $_ * 2 } @ARGV);    # Sequence<'add', Numeric…>
```

`ArrayRef[String]` is any number of strings. `Sequence<…>` lists the elements in order (the first four, then `2 more`), and `Numeric…` at the end means any number of numbers from there on. An `@array` and a reference to one are written the same way.

### Values that may not be there

```perl
my $found = find_item($id);                  # Maybe<Shop::Item>
my $first = $tags->[0];                      # Hopefully<String>
my $mugs  = $cost->{mug};                    # Hopefully<Numeric>
```

- `Maybe<T>` is a `T` or `undef`. Some path through the code gives `undef`, such as a bare `return;`.
- `Hopefully<T>` is a `T` if the element or key is there, and nothing shows that it is. `$tags` could be an empty list.

You get `Hopefully` on a value you took out of a list or hash: `$tags->[0]`, `$cost->{mug}`, `shift @list`, `pop @list`, and each variable in `my ($first, $second) = @list`.

Inside a hash’s type, a key that may be missing has a `?` instead: `{ unit?: String, w: Numeric }`.

A loop doesn’t add `Hopefully`. In `for my $tag (@$tags)`, `$tag` is a `String`, because the loop only runs for elements that are there.

Check the value and the mark goes away:

```perl
if (defined $found) {
    print $found->name;                      # $found: Shop::Item
}
my $sure = find_item($id) // die 'no item';  # Shop::Item
```

perl-lsp can warn when you use one without checking. These warnings are off by default: turn on `optionalDeref` for `Maybe`, and `uncheckedIndex` and `uncheckedKey` for `Hopefully`.

### More than one type

```perl
my $flag = $big ? 'r' : 'w';                 # 'r'|'w'
my $who  = $big ? $item : Shop::Cart->new;   # Shop::Cart|Shop::Item

sub start {
    my ($self, %opt) = @_;
    my $port = $opt{port} || 80;             # Numeric|…
}
```

`A|B` is one or the other. `…` at the end means “or something perl-lsp couldn’t work out”: `$port` is a number if the default is used, and whatever `$opt{port}` holds if not.

### What a sub returns

```perl
package Shop::Cart;

sub new   { my ($class) = @_; return bless { items => [] }, $class }       # → Self
sub add   { my ($self, $i) = @_; push @{ $self->{items} }, $i; return $self }  # → $self
sub total { my ($self) = @_; return 0 + @{ $self->{items} } }              # → Numeric
```

Here the comments are the inlay hints; hover gives the class as well. `$self` means the sub returns the object you called it on, so calls can be chained. `Self` means a new object of the class you called it on, which for a child class is the child.

### Types that contain themselves

A tree holds trees, which hold more trees. Written out in full, its type would never end, so perl-lsp points back to the part that repeats. It uses a name from your code when there is one, and `μ` when there isn’t.

```perl
sub tree {
    my ($depth) = @_;
    my $node = { depth => 0 + $depth };
    $node->{kid} = tree($depth - 1) if $depth;
    return $node;
}
```

Hover on `tree` shows `{ depth: Numeric, kid?: tree() }` on its first line. The part that repeats is exactly what `tree` returns, so `tree()` can stand for it.

Now write the same sub another way:

```perl
sub tree {
    my ($depth) = @_;
    return { depth => 0 + $depth, kid => $depth ? tree($depth - 1) : undef };
}
```

This time `kid` is a tree or `undef`, and no sub returns exactly that. With no name to use, perl-lsp makes one up: `{ depth: Numeric, kid: μT1. Maybe<{ depth: Numeric, kid: T1 }> }`.

Read `μT1.` as “call the type that follows `T1`”. Wherever `T1` turns up inside it, that whole type starts again. `μ` is the Greek letter mu, which is how type theory writes a type that contains itself. You’ll also see it on linked lists built in a loop.

When there is a name, hover shows both: the name on the first line, and the `μ` form of the same type on a second, because that one shows exactly where the repeating part starts. For the first `tree`, the second line is `recursive: μT1. { depth: Numeric, kid?: T1 }`.

## Telling perl-lsp a type

perl-lsp has no type comments and no syntax of its own. It reads types from ordinary Perl, so anything you add also works when the program runs.

### Attributes: write an `isa`

```perl
package Shop::Item;
use Moo;
use Types::Standard qw(Str Num Bool ArrayRef HashRef InstanceOf Maybe Dict Optional Tuple);

has name   => (is => 'ro', isa => Str);                              # String
has count  => (is => 'rw', isa => Num);                              # Numeric
has note   => (is => 'ro', isa => Maybe[Str]);                       # Maybe<String>
has gift   => (is => 'ro', isa => Bool);                             # Maybe<Bool>
has tags   => (is => 'ro', isa => ArrayRef[Str]);                    # ArrayRef[String]
has prices => (is => 'ro', isa => HashRef[Num]);                     # HashRef[Numeric]
has parent => (is => 'ro', isa => InstanceOf['Shop::Item']);         # Shop::Item
has point  => (is => 'ro', isa => Tuple[Num, Num]);                  # Sequence<Numeric, Numeric>
has size   => (is => 'ro', isa => Dict[w => Num, unit => Optional[Str]]);  # { unit?: String, w: Numeric }
```

The comment is the type you get when you read the attribute. `Bool` comes out as `Maybe<Bool>` because Types::Standard accepts `undef` for it.

Moose’s string types work too: `isa => 'Str'`, `isa => 'ArrayRef[Int]'`, and `isa => 'Shop::Item'` for a class. Inside brackets, spell a class with `InstanceOf`, as Types::Standard does: perl-lsp doesn’t read `'Maybe[Shop::Item]'`.

### Arguments: check them

Perl doesn’t say what a sub is passed, so perl-lsp usually shows no type for an argument. A check at the top gives it one for the rest of the sub:

```perl
sub print_label {
    my ($item, $rows, $copies) = @_;
    die 'need an item' unless $item->isa('Shop::Item');
    die 'need a list'  unless ref $rows eq 'ARRAY';
    assert_Int($copies);

    print $item->name;                       # $item: Shop::Item
    print scalar @$rows;                     # $rows: ArrayRef
    print $copies;                           # $copies: Numeric
}
```

These checks all work, in an `if` or with `return` or `die`:

| Check | Gives |
| --- | --- |
| `$x->isa('Shop::Item')`, `$x isa Shop::Item` | `Shop::Item` |
| `ref $x eq 'ARRAY'` (or `'HASH'`, `'CODE'`) | `ArrayRef`, `HashRef`, `CodeRef` |
| `defined $x` | the same type without `Maybe` or `Hopefully` |
| `is_Int($x)`, `assert_Int($x)` from Types::Standard | what that type gives in an `isa` |

### Return values: be consistent

A sub’s type is what its `return` lines give, put together. If it returns an object on one line and a bare `return;` on another, callers get `Maybe`. Dying instead keeps the plain type:

```perl
sub find_item { my ($id) = @_; return unless $id; return Shop::Item->new }        # → Maybe<Shop::Item>
sub get_item  { my ($id) = @_; die 'no id' unless $id; return Shop::Item->new }   # → Shop::Item
```

### Defaults: half an answer

```perl
sub connect_to {
    my (%opt) = @_;
    my $port = $opt{port} || 80;             # Numeric|…
    assert_Int($port);
    print $port;                             # $port: Numeric
}
```

perl-lsp knows the default, but not what a caller might pass. The check settles it.

### What it doesn’t read

- Types in comments or POD.
- Type::Params signatures.
- Moose unions in a string, such as `'Str|ArrayRef'`.

## Quick reference

| You see | It means |
| --- | --- |
| `Shop::Item` | an object of that class |
| `String`, `'read'` | any string, that exact string |
| `Numeric`, `Bool`, `Regexp`, `CodeRef`, `Undef` | a number, true or false, a `qr//`, a sub, `undef` |
| `{ id: Numeric, name: String }` | a hash with these keys |
| `{ id: Numeric, … }` | a hash with these keys and maybe others |
| `{ id?: Numeric }` | a hash where this key may be missing |
| `HashRef[T]`, `HashRef` | a hash with any keys holding `T`, a hash of anything |
| `ArrayRef[T]`, `ArrayRef` | a list of any number of `T`, a list of anything |
| `Sequence<A, B>` | exactly these elements, in this order |
| `Sequence<A, B…>` | an `A`, then any number of `B` |
| `Maybe<T>` | `T` or `undef` |
| `Hopefully<T>` | `T` if that key or element is there |
| `A\|B` | one or the other |
| `A&B` | both at once: an object that passed a check for each |
| `T\|…` | `T`, or something perl-lsp couldn’t work out |
| `→ $self` | returns the object it was called on |
| `→ Self` | returns a new object of the class it was called on |
| `tree()`, `T1` inside a type | the same type again, one level down |
| `DBIx::Class::ResultSet<User>` | a DBIx::Class result set of `User` rows |
| `TypeConstraint<T>` | a type object that checks for `T`, such as `ArrayRef[Int]` itself |
| `unknown` | no type known for this part |
