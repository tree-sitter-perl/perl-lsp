Stand-ins for the Mojolicious classes the CLI tests name, with no body but `new`'s. A CLI run
follows use lines, so the real distribution on `PERL5LIB` lands ~180 modules
(about 20 s in a debug build) for a three-line app. The tests that only need
these names to exist point `PERL5LIB` here instead. Tests that read real
Mojolicious answers keep reading the real one.
