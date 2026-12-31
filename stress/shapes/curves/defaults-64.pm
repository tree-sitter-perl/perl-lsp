package Defaults64;
# A method that sets defaults and calls itself with what they came to: what is
# passed on is a list of the hash, laid in the hash again (RT's Crypt.pm).
use strict;
use warnings;

sub find {
    my $self = shift;
    my %args = (
        key1 => undef,
        key2 => undef,
        key3 => undef,
        key4 => undef,
        key5 => undef,
        key6 => undef,
        key7 => undef,
        key8 => undef,
        key9 => undef,
        key10 => undef,
        key11 => undef,
        key12 => undef,
        key13 => undef,
        key14 => undef,
        key15 => undef,
        key16 => undef,
        key17 => undef,
        key18 => undef,
        key19 => undef,
        key20 => undef,
        key21 => undef,
        key22 => undef,
        key23 => undef,
        key24 => undef,
        key25 => undef,
        key26 => undef,
        key27 => undef,
        key28 => undef,
        key29 => undef,
        key30 => undef,
        key31 => undef,
        key32 => undef,
        key33 => undef,
        key34 => undef,
        key35 => undef,
        key36 => undef,
        key37 => undef,
        key38 => undef,
        key39 => undef,
        key40 => undef,
        key41 => undef,
        key42 => undef,
        key43 => undef,
        key44 => undef,
        key45 => undef,
        key46 => undef,
        key47 => undef,
        key48 => undef,
        key49 => undef,
        key50 => undef,
        key51 => undef,
        key52 => undef,
        key53 => undef,
        key54 => undef,
        key55 => undef,
        key56 => undef,
        key57 => undef,
        key58 => undef,
        key59 => undef,
        key60 => undef,
        key61 => undef,
        key62 => undef,
        key63 => undef,
        key64 => undef,
        @_
    );
    my @found;
    push @found, $self->find(%args, key1 => $_) foreach @{ $args{key1} };
    push @found, $self->find(%args, key2 => $_) foreach @{ $args{key2} };
    push @found, $self->find(%args, key3 => $_) foreach @{ $args{key3} };
    push @found, $self->find(%args, key4 => $_) foreach @{ $args{key4} };
    push @found, $self->find(%args, key5 => $_) foreach @{ $args{key5} };
    push @found, $self->find(%args, key6 => $_) foreach @{ $args{key6} };
    push @found, $self->find(%args, key7 => $_) foreach @{ $args{key7} };
    push @found, $self->find(%args, key8 => $_) foreach @{ $args{key8} };
    push @found, $self->find(%args, key9 => $_) foreach @{ $args{key9} };
    push @found, $self->find(%args, key10 => $_) foreach @{ $args{key10} };
    push @found, $self->find(%args, key11 => $_) foreach @{ $args{key11} };
    push @found, $self->find(%args, key12 => $_) foreach @{ $args{key12} };
    push @found, $self->find(%args, key13 => $_) foreach @{ $args{key13} };
    push @found, $self->find(%args, key14 => $_) foreach @{ $args{key14} };
    push @found, $self->find(%args, key15 => $_) foreach @{ $args{key15} };
    push @found, $self->find(%args, key16 => $_) foreach @{ $args{key16} };
    push @found, $self->find(%args, key17 => $_) foreach @{ $args{key17} };
    push @found, $self->find(%args, key18 => $_) foreach @{ $args{key18} };
    push @found, $self->find(%args, key19 => $_) foreach @{ $args{key19} };
    push @found, $self->find(%args, key20 => $_) foreach @{ $args{key20} };
    push @found, $self->find(%args, key21 => $_) foreach @{ $args{key21} };
    push @found, $self->find(%args, key22 => $_) foreach @{ $args{key22} };
    push @found, $self->find(%args, key23 => $_) foreach @{ $args{key23} };
    push @found, $self->find(%args, key24 => $_) foreach @{ $args{key24} };
    push @found, $self->find(%args, key25 => $_) foreach @{ $args{key25} };
    push @found, $self->find(%args, key26 => $_) foreach @{ $args{key26} };
    push @found, $self->find(%args, key27 => $_) foreach @{ $args{key27} };
    push @found, $self->find(%args, key28 => $_) foreach @{ $args{key28} };
    push @found, $self->find(%args, key29 => $_) foreach @{ $args{key29} };
    push @found, $self->find(%args, key30 => $_) foreach @{ $args{key30} };
    push @found, $self->find(%args, key31 => $_) foreach @{ $args{key31} };
    push @found, $self->find(%args, key32 => $_) foreach @{ $args{key32} };
    push @found, $self->find(%args, key33 => $_) foreach @{ $args{key33} };
    push @found, $self->find(%args, key34 => $_) foreach @{ $args{key34} };
    push @found, $self->find(%args, key35 => $_) foreach @{ $args{key35} };
    push @found, $self->find(%args, key36 => $_) foreach @{ $args{key36} };
    push @found, $self->find(%args, key37 => $_) foreach @{ $args{key37} };
    push @found, $self->find(%args, key38 => $_) foreach @{ $args{key38} };
    push @found, $self->find(%args, key39 => $_) foreach @{ $args{key39} };
    push @found, $self->find(%args, key40 => $_) foreach @{ $args{key40} };
    push @found, $self->find(%args, key41 => $_) foreach @{ $args{key41} };
    push @found, $self->find(%args, key42 => $_) foreach @{ $args{key42} };
    push @found, $self->find(%args, key43 => $_) foreach @{ $args{key43} };
    push @found, $self->find(%args, key44 => $_) foreach @{ $args{key44} };
    push @found, $self->find(%args, key45 => $_) foreach @{ $args{key45} };
    push @found, $self->find(%args, key46 => $_) foreach @{ $args{key46} };
    push @found, $self->find(%args, key47 => $_) foreach @{ $args{key47} };
    push @found, $self->find(%args, key48 => $_) foreach @{ $args{key48} };
    push @found, $self->find(%args, key49 => $_) foreach @{ $args{key49} };
    push @found, $self->find(%args, key50 => $_) foreach @{ $args{key50} };
    push @found, $self->find(%args, key51 => $_) foreach @{ $args{key51} };
    push @found, $self->find(%args, key52 => $_) foreach @{ $args{key52} };
    push @found, $self->find(%args, key53 => $_) foreach @{ $args{key53} };
    push @found, $self->find(%args, key54 => $_) foreach @{ $args{key54} };
    push @found, $self->find(%args, key55 => $_) foreach @{ $args{key55} };
    push @found, $self->find(%args, key56 => $_) foreach @{ $args{key56} };
    push @found, $self->find(%args, key57 => $_) foreach @{ $args{key57} };
    push @found, $self->find(%args, key58 => $_) foreach @{ $args{key58} };
    push @found, $self->find(%args, key59 => $_) foreach @{ $args{key59} };
    push @found, $self->find(%args, key60 => $_) foreach @{ $args{key60} };
    push @found, $self->find(%args, key61 => $_) foreach @{ $args{key61} };
    push @found, $self->find(%args, key62 => $_) foreach @{ $args{key62} };
    push @found, $self->find(%args, key63 => $_) foreach @{ $args{key63} };
    push @found, $self->find(%args, key64 => $_) foreach @{ $args{key64} };
    return @found;
}

sub all {
    my $self = shift;
    foreach my $one ($self->find(key1 => [1])) {
        print $one->{name};
    }
}

1;
