<?php

namespace App\Controller;

use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Response;

final class StaffController
{
    public function session(Request $request): JsonResponse
    {
        return new JsonResponse([
            'theme' => $request->cookies->get('theme'),
            'trace' => $request->headers->get('X-Trace-Id', 'none'),
        ]);
    }

    public function dropCache(string $region): Response
    {
        return new Response(status: 204);
    }
}
