<?php

use App\Controller\HarvestController;
use Symfony\Component\Routing\Loader\Configurator\RoutingConfigurator;

return static function (RoutingConfigurator $routes): void {
    $routes->add('hook', $_ENV['APP_HOOK_PATH'] ?? getenv('APP_HOOK_PATH'))
        ->controller([HarvestController::class, 'hook'])
        ->methods(['POST']);
};
