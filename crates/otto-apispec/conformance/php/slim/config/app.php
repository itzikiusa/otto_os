<?php

declare(strict_types=1);

use App\Action\SearchAction;
use App\Controller\HomeController;
use App\Middleware\ApiKey;
use DI\ContainerBuilder;
use Psr\Http\Message\ResponseInterface as Response;
use Psr\Http\Message\ServerRequestInterface as Request;
use Slim\Factory\AppFactory;
use Slim\Routing\RouteCollectorProxy;

require __DIR__ . '/../vendor/autoload.php';

AppFactory::setContainer((new ContainerBuilder())->build());
$app = AppFactory::create();
$app->setBasePath('/desk');
$app->addBodyParsingMiddleware();
$app->addRoutingMiddleware();
$app->addErrorMiddleware(false, false, false);

$app->get('/', HomeController::class . ':home')->setName('home');
$app->get('/healthz', function (Request $request, Response $response) {
    $response->getBody()->write('ok');
    return $response->withHeader('Content-Type', 'text/plain');
});
$app->any('/any', [HomeController::class, 'echo']);
$app->map(['PUT', 'POST'], '/echo', HomeController::class . ':echo');
$app->options('/probe', fn (Request $request, Response $response) => $response->withStatus(204));
$app->map(['HEAD'], '/probe', fn (Request $request, Response $response) => $response);
$app->get('/search', SearchAction::class);

(require __DIR__ . '/routes.php')($app);

$app->group('/staff', function (RouteCollectorProxy $group) {
    $group->delete('/cache/{region}', fn (Request $request, Response $response, array $args) => $response->withStatus(204));
    $group->get('/session', HomeController::class . ':session');
})->add(new ApiKey());

$app->redirect('/old', '/desk/', 301);
$app->post(getenv('APP_HOOK_PATH'), fn (Request $request, Response $response) => $response->withStatus(204));
$app->get(getenv('FEED_PATH') ?: '/feed.xml', HomeController::class . ':home');
foreach (['books', 'tools'] as $kind) {
    $app->get("/kinds/$kind", HomeController::class . ':home');
}

return $app;
