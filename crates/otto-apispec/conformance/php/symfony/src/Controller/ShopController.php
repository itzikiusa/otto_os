<?php

namespace App\Controller;

use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Response;

final class ShopController
{
    public function hook(): Response
    {
        return new Response(null, 204);
    }

    public function feed(): Response
    {
        return new Response('<rss></rss>', 200, ['Content-Type' => 'text/xml']);
    }

    public function hours(): JsonResponse
    {
        return new JsonResponse(['open' => 9, 'close' => 17]);
    }

    public function order(Request $request): JsonResponse
    {
        $guest = $request->request->get('guest');
        $packets = $request->request->getInt('packets');

        return new JsonResponse(['guest' => $guest, 'packets' => $packets]);
    }

    public function basket(): JsonResponse
    {
        return new JsonResponse([]);
    }
}
