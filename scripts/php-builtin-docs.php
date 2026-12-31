<?php
// What PHP's own functions do with the types they are given. The stubs that
// scripts/vendor-php-builtins.php packs say `callable` and `array`; it adds
// these tags to the comment of each function or class named here, whichever
// versions have it.
//
// One callback's parameters and one array's contents are all this says. Where
// a function's answer turns on something these tags can't say (`array_column`,
// `max`), it is left out rather than said wrong.
//
// A function that takes a parameter by reference leaves in it what its
// `@param-out` says; one written here without the tag leaves it as it was
// passed (`reset` moves the array's cursor and nothing more).

/**
 * @template K
 * @template T
 * @template R
 * @param (callable(T): R)|null $callback
 * @param array<K, T> $array
 * @return array<K, R>
 */
function array_map();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @param (callable((func_num_args() is 3 ? mixed : T), K): mixed)|null $callback
 * @return array<K, T>
 */
function array_filter();

/**
 * @template T
 * @template A
 * @template R
 * @param array<T> $array
 * @param callable(A|R, T): R $callback
 * @param A $initial
 * @return A|R
 */
function array_reduce();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @param callable(T, K): mixed $callback
 * @param-out array<K, mixed> $array
 */
function array_walk();

/**
 * @template T
 * @param array<T> $array
 * @param callable(T, T): int $callback
 */
function usort();

/**
 * @template T
 * @param array<T> $array
 * @param callable(T, T): int $callback
 */
function uasort();

/**
 * @template K
 * @param array<K, mixed> $array
 * @param callable(K, K): int $callback
 */
function uksort();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @param callable(T, K): bool $callback
 * @return T|null
 */
function array_find();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @param callable(T, K): bool $callback
 * @return K|null
 */
function array_find_key();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @param callable(T, K): bool $callback
 */
function array_any();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @param callable(T, K): bool $callback
 */
function array_all();

/**
 * @template R
 * @param callable(): R $callback
 * @return R
 */
function call_user_func();

/**
 * @template R
 * @param callable(): R $callback
 * @return R
 */
function call_user_func_array();

/**
 * @param callable(string[]): string $callback
 * @param-out int $count
 */
function preg_replace_callback();

/** @param (callable(string): void)|null $callback */
function spl_autoload_register();

/** @param (callable(\Throwable): void)|null $callback */
function set_exception_handler();

/** @param (callable(int, string, string, int): bool)|null $callback */
function set_error_handler();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @param-out array<K, T> $array
 */
function natsort();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @param-out array<K, T> $array
 */
function natcasesort();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @param-out array<K, T> $array
 */
function array_multisort();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @param-out array<K, T> $array
 */
function extract();

/** @param-out (func_num_args() is 3 ? array<string> : array) $matches */
function preg_match();

/** @param-out (func_num_args() is 3 ? array<list<string>> : array) $matches */
function preg_match_all();

/**
 * @template T
 * @param array<T> $array
 * @return T|null
 */
function array_pop();

/**
 * @template T
 * @param array<T> $array
 * @return T|null
 */
function array_shift();

/**
 * @template T
 * @param array<T> $array
 * @return T|false
 */
function reset();

/**
 * @template T
 * @param array<T> $array
 * @return T|false
 */
function end();

/**
 * @template T
 * @param array<T> $array
 * @return T|false
 */
function current();

/**
 * @template T
 * @param array<T> $array
 * @return T|false
 */
function next();

/**
 * @template T
 * @param array<T> $array
 * @return T|false
 */
function prev();

/**
 * @template T
 * @param array<T> $array
 * @return list<T>
 */
function array_values();

/**
 * @template K
 * @param array<K, mixed> $array
 * @return list<K>
 */
function array_keys();

/**
 * @template K
 * @param array<K, mixed> $array
 * @return K|null
 */
function array_key_first();

/**
 * @template K
 * @param array<K, mixed> $array
 * @return K|null
 */
function array_key_last();

/**
 * @template K
 * @param array<K, mixed> $haystack
 * @return K|false
 */
function array_search();

/**
 * @template K
 * @template T
 * @param array<K, T> ...$arrays
 * @return array<K, T>
 */
function array_merge();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @return array<K, T>
 */
function array_slice();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @return array<K, T>
 */
function array_reverse();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @return array<K, T>
 */
function array_unique();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @return array<K, T>
 */
function array_diff();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @return array<K, T>
 */
function array_diff_key();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @return array<K, T>
 */
function array_intersect();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @return array<K, T>
 */
function array_intersect_key();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @return list<array<K, T>>
 */
function array_chunk();

/**
 * @template K
 * @template T
 * @param array<K> $keys
 * @param array<T> $values
 * @return array<K, T>
 */
function array_combine();

/**
 * @template K
 * @template T
 * @param array<K> $keys
 * @param T $value
 * @return array<K, T>
 */
function array_fill_keys();

/**
 * @template T
 * @param T $value
 * @return array<int, T>
 */
function array_fill();

/**
 * @template K
 * @template T
 * @param array<K, T> $array
 * @return array<T, K>
 */
function array_flip();

/**
 * @template K
 * @template T
 * @param iterable<K, T> $iterator
 * @return array<K, T>
 */
function iterator_to_array();

/**
 * Runs the iterator it walks for a method it doesn't have.
 *
 * @method mixed __call(string $name, array $arguments)
 */
class RecursiveIteratorIterator;
