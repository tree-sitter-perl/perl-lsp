<?php

class Dog implements Countable
{
    static function make(): Dog { return new Dog; }
    function count(): int { return 0; }
}
class Cat {}

class App
{
    /** @return ($c is null ? App : class-string<Dog>) */
    function which($c) {}
}

class Kennel
{
    public ?Dog $dog = null;
    function grow(?Dog &$d) { $d = new Dog; }
    function filled() { $this->grow($this->dog); $byRef = $this->dog; return $byRef; }
    function lazily() { if (!$this->dog) { $this->dog = new Dog; } $written = $this->dog; return $written; }
}

function pick($x) { if ($x instanceof Dog) { return 1; } return 'a'; }

function uses($h, string $mode)
{
    $class = (new App)->which('x');
    $made = $class::make();
    $picked = pick(new Cat);
    if (is_countable($h)) { $counted = $h; }
    $merged = ['a' => 1] + ['b' => 'x'];
    match ($mode) { 'a' => $arm = 1, 'b' => $arm = 'two' };
    $matched = $arm;
    echo NO_SUCH_CONSTANT;
}

trait T { function m() { return 1; } }
trait U { function m() { return 'u'; } }
class Both { use U, T { T::m insteadof U; } }
$chosen = (new Both)->m();
