<?php
namespace Shop;

$cart = new Cart(1, 'tea');
$cart->add('tea', 2);
$cart->add('tea', gift: true);
total(1, 2, 3);
usort($xs, function ($a, $b) { return [$a, $b]; });
total(4, 
