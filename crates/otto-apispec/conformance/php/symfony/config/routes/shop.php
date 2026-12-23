<?php

use App\Controller\ShopController;
use Symfony\Component\Routing\Loader\Configurator\RoutingConfigurator;

return static function (RoutingConfigurator $routes): void {
    $routes->add('hook', getenv('APP_HOOK_PATH'))->controller([ShopController::class, 'hook'])->methods(['POST']);
    $routes->add('feed', getenv('FEED_PATH') ?: '/feed.xml')->controller([ShopController::class, 'feed'])->methods(['GET']);

    foreach (['bulbs', 'pots'] as $ware) {
        $routes->add("ware_$ware", "/wares/$ware")->controller([ShopController::class, 'feed'])->methods(['GET']);
    }

    $shop = $routes->collection('shop_')->prefix('/shop');
    $shop->add('hours', '/hours')->controller([ShopController::class, 'hours'])->methods(['GET']);
    $shop->add('order', '/orders')->controller([ShopController::class, 'order'])->methods(['POST']);

    // One address for every language.
    $routes->import('../basket.php')->prefix(['en' => '', 'nl' => '/nl']);
};
