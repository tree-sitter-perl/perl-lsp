# Who closes each TODO

A `TODO(<tag>)` in the code states its rule: what is wrong, and what holds
once it is closed. This file says who closes it. The owner is a piece of work,
not a person or a chat thread, and the comment does not repeat it. An owner is
an epic (`docs/epics/`) or a line of `docs/ROADMAP.md` §"Work with no epic
file".

A new marker gets its line here in the same change, and a closed one loses it.
The release audit runs this, which prints a tag only one side has:

```
diff <(git grep -hoE 'TODO\([a-z][a-z0-9-]+\)' -- src queries frameworks docs/adr 'docs/prompt-*' | sort -u) \
     <(grep -oE '^`[a-z0-9-]+`|, `[a-z0-9-]+`|^\| `[a-z0-9-]+`' docs/todo-owners.md | grep -oE '[a-z][a-z0-9-]+' | sort -u | sed 's/.*/TODO(&)/')
```

## Owned

### Whole program

`accessor-result-writes`, `arg-key-flows-to-slot`, `class-tests-by-argument`, `closed-stored-reads`,
`closure-call-writes`, `effect-by-argument`, `effect-wrappers`,
`imported-variable-binding`, `named-arg-binding`, `named-parameter-default`, `perl-kind-tests`, `readonly-closure-writes`,
`readonly-construction-calls`

### Inferred bounds

`method-params`, `returned-containers`

### Callables

`callable-classes`, `callable-values`, `wrapped-ends`, `wrapper-order`

### PHP's next round

`by-reference-places`, `class-string-returns`, `closure-bind-scope`, `get-visibility-diagnostic`, `pack-receiver-symbol`,
`php-array-plus`, `php-match-branches`, `trait-insteadof`, `unseen-member-writes`

### Solver follow-ups

`alike-by-its-own-answer`, `assumed-across-files`, `begin-order`, `blessed-in-its-own-system`, `cap-forgets-classes`, `chain-depth-cap`, `cut-answer-order`,
`cycle-charge`, `cycle-close-binders`, `dispatched-arg-writes`,
`escape-own-read`, `held-key-asks-no-class`, `held-list-splice`, `list-any-positions`,
`list-of-top`, `magic-increment`, `memo-spelling`,
`no-arity-case-terms`, `one-rest-per-map`, `open-into-binder`,
`open-stored-rest`, `recursion-normal-form`,
`reference-gate`, `returned-argument`, `scalar-entry-one-value`,
`shared-print`, `slot-guard-value`, `slurpy-parameter`, `tests-keep-nothing`, `waited-callee`, `waited-concat`,
`waited-marks`, `write-spelling`

### C/C++ macros

`macro-control-spans`

### Type gaps from the Jedi comparison

`changed-attributes`

### False warnings

`element-receiver-lints`, `enabled-features`,
`glob-prototype-computed-name`, `indirect-list-unnamed-class`,
`kept-tag-pattern`, `own-question-guards`, `sliced-reference-argument`,
`tied-variables`

### Epic 13 (pack languages)

`dataclass-framework-family`, `dataclass-inherited-fields`,
`except-tuple-binds`, `kind-tests`, `member-write-values`, `pack-collected-keys`, `pack-initializer-kind`

### Epic 16 (control flow)

`finally-loop-paths`

## Waiting on something named

| Tag | Waits for |
|---|---|
| `ref-site-links` | held by Veesh: the ref-index tables move onto `CallSite` as one piece of work |
| `single-registration-target` | `docs/prompt-unify-language-paths.md`, parked |
| `names-class-predicate` | a cleanup with no change in answers; the coverage map in `docs/epics/README.md` has the row |
| `wasm-store-persistence` | the browser build's forward work (`docs/adr/wasm-target.md`) |
| `dependency-lane-id` | the first reader that must tell lanes apart |
| `dependency-custom-lane` | the first package manager no lane describes |
| `cursor-path-from-tree` | `docs/ROADMAP.md` §"Not in an epic" |

## No owner

Nobody has taken these. The heading is the work each would fit, not a
commitment.

### Would fit: Solver follow-ups

`brand-join`, `cut-consults-on-own-lane`, `def-use`, `element-typed-array`,
`evaluation-order-later-writes`, `falsy-part`, `kept-key-after-death`,
`nested-modifier-skips`, `ref-of-an-exact-class`, `solver-cycle-none`

### Would fit: Whole program

`assigned-unify`, `effect-visibility`, `kept-arguments`,
`member-bound-across-files`, `member-write-declared-elsewhere`,
`next-method-siblings`, `replaced-elsewhere`, `replaced-methods`,
`slot-owner-deferred`

### Would fit: False warnings

`bitwise-feature`, `dbic-row-deref`, `dead-fallback-lint`, `noreturn-callee`

### Would fit: Epic 13 (pack languages)

`construction-navigation`, `construction-union-retrieval`,
`cpp-by-reference`, `cpp-char-pointer-string`, `cpp-out-of-line-static`, `cpp-wrapper-deref`,
`generator-elements`, `implicit-receiver-nav`, `mandatory-space-tags`,
`module-values`, `pack-pure-calls`, `pack-returned-moves`,
`python-container-escape`, `python-stdlib-roots`, `unknown-constants`,
`walrus-evaluation-order`, `write-capture-declarations`

### Would fit: Epic 15 (query paths)

`pack-prune`, `perl-scanned-scope`, `perl-watcher-cap`

### Would fit: Not in an epic (small)

`catalyst-attribute-words`, `do-loop-node`, `method-token-modifiers`, `perl-missing-new`
