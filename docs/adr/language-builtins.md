# What a language itself declares

`strlen`, `DateTime` and `PHP_EOL` are declared by no file of a project. They
come to the server as files of the language, and everything past the
dependency map reads them as it reads an installed package's: a jump opens the
file, a hover shows its comment, a call gives what the declaration says.

## Plain source, one set a version

`scripts/vendor-php-builtins.php` writes `vendored/builtins/php.zst` from a
release of JetBrains' phpstorm-stubs (Apache 2.0). The stubs say in attributes
which PHP a declaration is for and what type it had in each; the script settles
those and writes the plain PHP one version sees. So the engine learns no
marks, and `modify(): static` is a return type like any other. Files the
versions share are packed once: seven versions are 1.2 MB.

## What a function makes of what it is passed

The stubs say `callable` and `array` of `array_map`, so a call would type
nothing of what comes out. `scripts/php-builtin-docs.php` holds docblock tags for
the common functions whose answer is made of their arguments, and the vendoring
script writes them into those functions' comments as `@phpstan-` tags. They are
read as a project's own comment is: no table in the engine names a PHP function.
The script refuses a name no stub declares.

A function is left out where the tags can't say what it does. `array_filter`
passes its callback the value, the key or both, by a third argument whose number
no type here holds, so its tag asks how many arguments the call passes
(`func_num_args() is 3`, `Subject::Passes`) and says the value only without one.

## Unpacked, never piled up

`build::builtins` unpacks the one version a project needs to
`<cache>/builtins/php/<version>/` the first time it is asked for, all projects
sharing it, 11 MB each. A directory is written apart and moved into place, its
list of names last, stamped with the archive's hash. A binary with another
archive replaces it and drops every other version's old files at the same
time, so at most one directory a version is ever there. The kept dependency
map is versioned by the same hash and lists the names file among its inputs.

The version is the oldest `composer.json` lets the project run on
(`config.platform.php`, else the lowest `require.php` admits), so a function
newer than that is not taken for granted; the newest held without one.

## Only what is called

`Lane::Holds` maps each name to the file that declares it. A file here declares
many names, so an ask for one lands the file by path, under everything it
declares, once. The lane is first and ends the search: no package can declare
a name the language has, so a polyfill never answers for it. A project's own
declaration still does, as it does ahead of any installed file.

A class is asked for as every class is. A function or constant is asked for
because the file calls it (`FileAnalysis::referenced_free_names`, the global
name a bare call may have), as `Ask::Free`, which no other lane answers: a call
to `user()` is no reason to look for a class file `user.php`.

A language whose built-ins are files later (Python's typeshed,
`TODO(python-stdlib-roots)`) needs an archive and a line in its reader.
