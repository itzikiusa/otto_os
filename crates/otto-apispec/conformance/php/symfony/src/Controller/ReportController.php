<?php

namespace App\Controller;

use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\Routing\Attribute\Route;

#[Route('/report', name: 'report', methods: ['GET'])]
final class ReportController
{
    public function __invoke(): JsonResponse
    {
        return new JsonResponse(['packets' => 12]);
    }
}
