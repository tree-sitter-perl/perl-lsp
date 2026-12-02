package Shop::Jobs;
use Mojo::Base 'Mojolicious::Plugin', -signatures;

# Background jobs with Minion.
sub register ( $self, $app, $conf ) {
    $app->plugin( Minion => { SQLite => 'shop.db' } );

    # Minion's own events: Minion emits worker when one starts.
    $app->minion->on( worker => sub ( $minion, $worker ) { $app->log->debug('worker up') } );

    # A task is registered by name.
    $app->minion->add_task(
        send_receipt => sub ( $job, %args ) {
            my $to    = $args{to};
            my $total = $args{total};
            $job->finish("receipt for $total sent to $to");
        }
    );

    # Enqueued by the same name, with the arguments the task reads.
    $app->helper(
        queue_receipt => sub ( $c, $order ) {
            return $app->minion->enqueue( send_receipt => [ to => 'me@example.com', total => 12 ], { priority => 5 } );
        }
    );
}

1;
