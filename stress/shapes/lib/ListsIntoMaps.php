<?php
// A list each loop turns into a map: a string key makes it one, and the map
// has to stand above every list it can come from for the loop to settle.

function a_named_key_after_a_computed_one($k) {
    $h = [];
    while (1) { $h[$k] = 1; $h['a'] = 1; }
    return $h;
}

function a_key_taken_out() {
    $h = [];
    while (1) { unset($h['a']); }
    return $h;
}

function a_named_key_on_one_path($k) {
    $h = [];
    while (1) { $h[$k] = 1; if ($k) { $h['a'] = 1; } }
    return $h;
}

function long_lists_beside_maps($k) {
    $h = [1, 2, 3, 4, 5, 6, 7, 8];
    foreach ($k as $i => $v) {
        if ($i) { $h[] = $v; } elseif ($v) { $h = ['a' => $h]; } else { $h['b'] = [$h]; }
    }
    return $h;
}

function each_through_the_other($k) {
    $rows = [];
    $row = [];
    foreach ($k as $v) {
        $rows[] = $row;
        $row = $rows;
        $row['last'] = $rows[$v];
    }
    return [$rows, $row];
}
