<?php
// Prints the routes of the application; an optional part gives one line with and one without it.
declare(strict_types=1);

$app = require __DIR__ . '/config/app.php';

function forms(string $pattern): array
{
    $open = null;
    $depth = 0;
    for ($i = 0; $i < strlen($pattern); $i++) {
        $c = $pattern[$i];
        if ($c === '{') {
            $depth++;
        } elseif ($c === '}') {
            $depth--;
        } elseif ($c === '[' && $depth === 0) {
            $without = substr($pattern, 0, $i);
            return [$without, ...forms($without . substr($pattern, $i + 1, -1))]; // optional parts only stand at the end
        }
    }
    return [$pattern];
}

function plain(string $path): string
{
    $out = '';
    for ($i = 0; $i < strlen($path); $i++) {
        if ($path[$i] !== '{') {
            $out .= $path[$i];
            continue;
        }
        for ($end = $i, $depth = 0; ; $end++) {
            $depth += ['{' => 1, '}' => -1][$path[$end]] ?? 0;
            if ($depth === 0) {
                break;
            }
        }
        [$name, $regex] = explode(':', substr($path, $i + 1, $end - $i - 1), 2) + [1 => ''];
        $out .= '{' . trim($name) . (trim($regex) === '.*' ? ':path' : '') . '}';
        $i = $end;
    }
    return $out;
}

foreach ($app->getRouteCollector()->getRoutes() as $route) {
    $methods = $route->getMethods();
    if (count(array_intersect($methods, ['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'OPTIONS'])) === 6) {
        $methods = ['ANY'];
    }
    foreach (array_unique(forms($route->getPattern())) as $form) {
        foreach ($methods as $method) {
            echo $method, "\t", $app->getBasePath() . (plain($form) ?: ($app->getBasePath() ? '' : '/')), "\t\t\n";
        }
    }
}
