use strict;
use warnings;

do "$ENV{SITE}/hooks.pl";
need('ten');

{
    last if $ENV{BARE};
    do './more.pl';
}
more('ten');
