// mojo-base: `use Mojo::Base 'Shop::Controller', -signatures` names the class
// the package inherits from. Its flags name none, and what `-base` makes the
// package is core's.

fn id() { "mojo-base" }

fn api() { 2 }
fn language() { "perl" }
fn triggers() { [] }

// Jojo::Base is Mojo::Base with a `with` of its own for roles.
fn class_names() {
    [
        #{ at: #{ import_list: #{ "module": "Mojo::Base" } }, inherits: "adds" },
        #{ at: #{ "call": #{ target: #{ Sub: #{ "package": "Jojo::Base", name: "with" } }, place: #{ any: true } } },
           inherits: "composes" },
    ]
}
