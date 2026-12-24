<?php

declare(strict_types=1);

namespace App\Controller;

use Psr\Http\Message\ResponseInterface as Response;
use Psr\Http\Message\ServerRequestInterface as Request;

final class HomeController
{
    public function home(Request $request, Response $response): Response
    {
        $response->getBody()->write('<h1>Lending desk</h1>');
        return $response;
    }

    public function echo(Request $request, Response $response): Response
    {
        return $this->json($response, ['method' => $request->getMethod()]);
    }

    public function params(Request $request, Response $response, array $args): Response
    {
        return $this->json($response, ['args' => implode('|', $args)]);
    }

    public function session(Request $request, Response $response): Response
    {
        return $this->json($response, [
            'theme' => $request->getCookieParams()['theme'] ?? null,
            'trace' => $request->getHeaderLine('X-Trace-Id') ?: 'none',
        ]);
    }

    private function json(Response $response, array $data): Response
    {
        $response->getBody()->write(json_encode($data));
        return $response->withHeader('Content-Type', 'application/json');
    }
}
