<?php
namespace Shop;

class Cart
{
    public function __construct(int $price, string $name = '') {}
    public function add(string $item, int $count = 1, bool $gift = false): self { return $this; }
}

function total(int $price, int $count): int { return $price * $count; }
