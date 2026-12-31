use strict;
use warnings;
use FindBin;

require "$FindBin::Bin/acme/hooks.pl";
need('ten');

{
    last if $ENV{BARE};
    do './more.pl';
}
more('ten');
