<?php
// Prints the route collection; an optional parameter gives one line with and one without it.
declare(strict_types=1);

use Illuminate\Contracts\Http\Kernel;
use Illuminate\Support\Facades\Route;

require __DIR__ . '/vendor/autoload.php';
$app = require __DIR__ . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

function forms(string $uri): array
{
    if (!preg_match('~/?\{(\w+)\?\}~', $uri, $m)) {
        return [$uri];
    }
    return [...forms(str_replace($m[0], '', $uri)), ...forms(str_replace($m[0], str_replace('?', '', $m[0]), $uri))];
}

foreach (Route::getRoutes()->getRoutes() as $route) {
    $methods = $route->methods();
    $kind = match (true) {
        $route->isFallback, $route->uri() === 'up', str_starts_with($route->uri(), 'storage/') => 'implicit',
        default => '',
    };
    if (!array_diff(['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'OPTIONS'], $methods)) {
        $methods = ['ANY'];
    }
    foreach (forms($route->uri()) as $uri) {
        foreach ($route->wheres as $name => $pattern) {
            if ($pattern === '.*') {
                $uri = str_replace("{{$name}}", "{{$name}:path}", $uri);
            }
        }
        foreach ($methods as $method) {
            $twin = $method === 'HEAD' && in_array('GET', $methods, true);
            echo $method, "\t/", ltrim($uri, '/'), "\t", $twin ? 'implicit' : $kind, "\t", $route->getDomain(), "\n";
        }
    }
}
