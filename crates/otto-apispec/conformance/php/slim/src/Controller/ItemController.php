<?php

declare(strict_types=1);

namespace App\Controller;

use Psr\Http\Message\ResponseInterface as Response;
use Psr\Http\Message\ServerRequestInterface as Request;
use Slim\Exception\HttpBadRequestException;
use Slim\Exception\HttpNotFoundException;

final class ItemController
{
    private const ITEM = ['id' => 1, 'title' => 'Drill', 'price' => 2.5, 'lent' => false, 'tags' => ['tool']];

    public function index(Request $request, Response $response): Response
    {
        $query = $request->getQueryParams();
        $limit = (int) ($query['limit'] ?? 10);
        return $this->json($response, ['items' => array_fill(0, min($limit, 2), self::ITEM), 'tag' => $query['tag'] ?? null]);
    }

    public function store(Request $request, Response $response): Response
    {
        $data = (array) $request->getParsedBody();
        if (empty($data['title'])) {
            throw new HttpBadRequestException($request, 'title needed');
        }
        return $this->json($response, ['id' => 2, 'title' => $data['title'], 'price' => $data['price'] ?? 1.5] + self::ITEM, 201);
    }

    public function show(Request $request, Response $response, array $args): Response
    {
        if ($args['id'] === '0') {
            throw new HttpNotFoundException($request);
        }
        return $this->json($response, ['id' => (int) $args['id']] + self::ITEM);
    }

    public function rename(Request $request, Response $response, array $args): Response
    {
        $title = $request->getParsedBody()['title'];
        return $this->json($response, ['id' => (int) $args['id'], 'title' => $title]);
    }

    public function destroy(Request $request, Response $response): Response
    {
        return $response->withStatus(204);
    }

    public function photo(Request $request, Response $response): Response
    {
        // Browsers and PHP itself only read uploads of a POST request.
        [$body, $boundary] = [(string) $request->getBody(), substr(strstr($request->getHeaderLine('Content-Type'), 'boundary=') ?: '', 9)];
        return $this->json($response, ['parts' => $boundary === '' ? 0 : substr_count($body, "--$boundary\r\n")]);
    }

    public function loan(Request $request, Response $response): Response
    {
        $form = $request->getParsedBody();
        $scan = $request->getUploadedFiles()['scan'];
        return $this->json($response, ['guest' => $form['guest'], 'scan' => $scan->getClientFilename()]);
    }

    private function json(Response $response, array $data, int $status = 200): Response
    {
        $response->getBody()->write(json_encode($data));
        return $response->withHeader('Content-Type', 'application/json')->withStatus($status);
    }
}
