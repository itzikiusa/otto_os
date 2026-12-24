<?php

namespace App\Club;

use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\Routing\Attribute\Route;

final class ClubController
{
    #[Route('/', name: 'home', methods: ['GET'])]
    public function home(int $club): JsonResponse
    {
        return new JsonResponse(['club' => $club]);
    }

    #[Route('/members/{member}', name: 'member', methods: ['GET'])]
    public function member(int $club, string $member): JsonResponse
    {
        return new JsonResponse(['club' => $club, 'member' => $member]);
    }
}
