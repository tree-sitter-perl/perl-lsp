# A recursion whose arguments hold what its last round answered (`{@_}`
# handed on), cut down from Class::MOP::Class. Its class goes up to one no
# file holds, so each round is solved before the next is met.
package HandedOn;
use parent 'HandedOnBase';

sub initialize {
    my $class = shift;
    my $name  = shift;
    return $class->build(name => $name, @_);
}

sub build {
    my $class   = shift;
    my $options = @_ == 1 ? $_[0] : {@_};
    my $meta    = $class->_new($options);
    return $meta;
}

sub _new {
    my $class = shift;
    return HandedOn->initialize($class)->new_object(@_) if $class ne __PACKAGE__;
    my $options = @_ == 1 ? $_[0] : {@_};
    return $options;
}

sub new_object {
    my $class = shift;
    return $class->build(@_) if $class->isa('HandedOn');
    return $class->make(@_);
}

1;
