<?php
// Turns the JSON of debug:router into lines; parts that may be left out give one line with and one without.
declare(strict_types=1);

function forms(string $path, array $route): array
{
    $defaults = $route['defaults'] ?? [];
    if (preg_match('~^(.*)([/,;.:\-_\~*+=@|])\{(\w+)\}$~', $path, $m) && is_array($defaults) && array_key_exists($m[3], $defaults)) {
        return [...forms($m[1] === '' ? '/' : $m[1], $m[1] === '' ? [] : $route), $path];
    }
    return [$path];
}

foreach (json_decode(file_get_contents($argv[1]), true) as $name => $route) {
    foreach (forms($route['path'], $route) as $path) {
        foreach (is_array($route['requirements']) ? $route['requirements'] : [] as $key => $pattern) {
            if (in_array($pattern, ['.+', '.*'], true)) {
                $path = str_replace("{{$key}}", "{{$key}:path}", $path);
            }
        }
        $path = str_replace('{!', '{', $path);
        foreach (explode('|', $route['method']) as $method) {
            echo $method, "\t", $path, "\t", str_starts_with($name, '_preview') ? 'implicit' : '', "\t", $route['host'] === 'ANY' ? '' : $route['host'], "\n";
        }
    }
}
