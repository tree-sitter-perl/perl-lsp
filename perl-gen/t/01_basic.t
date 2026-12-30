#!/usr/bin/env perl
use v5.36;
use utf8;
use warnings;
use open ':std', ':encoding(UTF-8)';
use experimental 'signatures';

use Test::More;
use FindBin ();
use lib "$FindBin::RealBin/../lib";
use lib "$FindBin::RealBin/fixtures/lib";

use App::PerlLSP::PluginGen::ImportBase ();

my $rhai = App::PerlLSP::PluginGen::ImportBase::generate_plugin(
    'My::TestKit',
    lib_paths => ["$FindBin::RealBin/fixtures/lib"],
);

# --- Plugin metadata -------------------------------------------------

like $rhai, qr/fn id\(\) \{ "my-testkit-generated" \}/,
    'plugin id derived from kit class';
like $rhai, qr/^fn api\(\) \{ 2 \}\nfn language\(\) \{ "perl" \}$/m, 'names its API and language';
like $rhai, qr/fn triggers\(\) \{ \[ \#\{ Always: \(\) \} \] \}/,
    'unconditional trigger (on_use checks module_name itself)';
like $rhai, qr/if ctx\.module_name != "My::TestKit" \{ return \[\]; \}/,
    'module-name gate at top of on_use';

# --- @IMPORT_MODULES (no-prefix, bareword, `>`, coderef, multi-arg) --

like $rhai,
    qr/out \+= \#\{ "SyntheticUse": \#\{ "module": "Moo", "args": \[\], "span": ctx\.span \}\};/,
    'no-prefix entry → empty args';
like $rhai,
    qr/out \+= \#\{ "SyntheticUse": \#\{ "module": "strict", "args": \[\], "span": ctx\.span \}\};/,
    'bareword (no fat-comma) → no args';
like $rhai,
    qr/"module": "feature", "args": \[":5.38"\]/,
    '`>` prefix → use-into; args carry the list';
like $rhai,
    qr/"module": "Future::AsyncAwait", "args": \["future_class", "Mojo::Promise"\]/,
    'multi-element args list preserved';

# --- Unimport sigils → TODO ------------------------------------------

like $rhai,
    qr|// TODO: unimport feature \[switch\] \(via use\)|,
    '`-` prefix → unimport TODO (via use)';
like $rhai,
    qr|// TODO: unimport warnings \[experimental::for_list\] \(via import_into\)|,
    '`>-` prefix → unimport TODO (via import_into)';

# --- Coderef probing -------------------------------------------------
# The @IMPORT_MODULES coderef returns `'Carp::Clan' => ["^Mojo"]`;
# probing runs it and turns the return value into a SyntheticUse.

like $rhai,
    qr/"module": "Carp::Clan", "args": \[\]/,
    'coderef return value → bare `use` SyntheticUse (runtime args dropped)';

# The -Controller bundle coderef calls
# `$args->{package}->can('extends')->('Mojolicious::Controller')`;
# the probe records it and emits a PackageParent on the consumer.

like $rhai,
    qr/"PackageParent": \#\{ "package": ctx\.current_package, "parent": "Mojolicious::Controller" \}/,
    'coderef `extends` side effect → PackageParent (probe recorded the call)';

# --- Bundle dispatch -------------------------------------------------

like $rhai, qr/if bundle == "Class" \{/, '-Class bundle branch present';
like $rhai, qr/if bundle == "Controller" \{/, '-Controller bundle branch present';
like $rhai, qr/if bundle == "Plugin" \{/,  '-Plugin bundle branch present';
like $rhai, qr/if bundle == "Schema" \{/,  '-Schema bundle branch present';

# --- `<` prefix emits early within its bundle ------------------------
# In -Plugin: `<Mojo::Base => ['Mojolicious::Plugin']` is listed
# AFTER `'Some::Helper'` in the source but must emit FIRST so the
# base-class is set up before non-`<` entries.

my ($plugin_block) = $rhai =~ /if bundle == "Plugin" \{(.+?)\n    \}/s;
ok defined $plugin_block, 'extracted -Plugin block';
my $mojo_pos = index $plugin_block, 'Mojo::Base';
my $helper_pos = index $plugin_block, 'Some::Helper';
ok $mojo_pos != -1 && $helper_pos != -1, 'both entries present in -Plugin block';
ok $mojo_pos < $helper_pos,
    '`<`-prefixed Mojo::Base emits before Some::Helper despite source order';

# --- A parent's class is an arg --------------------------------------

like $rhai,
    qr/"module": "parent", "args": \["Co::Schema"\]/,
    'parent-shape entry carries the class as its arg';

done_testing;
