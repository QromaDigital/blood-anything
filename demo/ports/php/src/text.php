<?php

declare(strict_types=1);

function slug(string $text): string
{
    preg_match_all('/[a-z0-9]+/', strtolower($text), $found);
    return implode('-', $found[0]);
}

function gcd(int $a, int $b): int
{
    while ($b !== 0) {
        [$a, $b] = [$b, $a % $b];
    }
    return $a;
}

/** @param list<float> $xs */
function mean(array $xs): float
{
    if ($xs === []) {
        throw new InvalidArgumentException('empty');
    }
    $sum = 0.0;
    foreach ($xs as $x) {
        $sum += $x;
    }
    return $sum / count($xs);
}

/** @return list<string> */
function fields(string $line): array
{
    return explode(',', $line);
}
