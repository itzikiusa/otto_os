<?php

declare(strict_types=1);

use App\Controller\HomeController;
use App\Controller\ItemController;
use App\Middleware\BearerLogin;
use Slim\App;
use Slim\Interfaces\RouteCollectorProxyInterface as Group;

const ITEM = '/{id:[0-9]+}';

return function (App $app) {
    $app->group('/api/v1', function (Group $group) {
        $group->group('/items', function (Group $items) {
            $items->get('', ItemController::class . ':index');
            $items->post('', [ItemController::class, 'store'])->add(BearerLogin::class);
            $items->get(ITEM, ItemController::class . ':show')->setName('item');
            $items->patch(ITEM, ItemController::class . ':rename');
            $items->delete(ITEM, ItemController::class . ':destroy')->add(BearerLogin::class);
            $items->put(ITEM . '/photo', ItemController::class . ':photo');
        });
        $group->post('/loans', ItemController::class . ':loan');
    });

    // Optional parts, a pattern with braces, several values in a segment, the rest of the address.
    $app->get('/news[/{year:\d{4}}[/{month}]]', HomeController::class . ':params');
    $app->get('/users[/{id}]', HomeController::class . ':params');
    $app->get('/range/{from}-{to}', HomeController::class . ':params');
    $app->get('/pages/{name}.{format:json|html}', HomeController::class . ':params');
    $app->get('/files/{path:.*}', HomeController::class . ':params');
};
