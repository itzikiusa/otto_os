<?php

namespace Symfony\Component\Routing\Loader\Configurator;

use App\Controller\ShopController;

return Routes::config([
    'basket' => [
        'path' => '/basket',
        'controller' => [ShopController::class, 'basket'],
        'methods' => ['GET'],
    ],
]);
