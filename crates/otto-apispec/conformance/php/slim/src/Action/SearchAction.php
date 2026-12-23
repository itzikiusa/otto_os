<?php

declare(strict_types=1);

namespace App\Action;

use Psr\Http\Message\ResponseInterface;
use Psr\Http\Message\ServerRequestInterface;

final class SearchAction
{
    public function __invoke(ServerRequestInterface $request, ResponseInterface $response, array $args): ResponseInterface
    {
        $words = $request->getQueryParams()['q'] ?? '';
        $response->getBody()->write(json_encode(['q' => $words]));
        return $response->withHeader('Content-Type', 'application/json');
    }
}
