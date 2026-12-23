<?php

namespace App\Offer;

use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\Routing\Attribute\Route;

final class OfferController
{
    #[Route('/offers', name: 'offers', methods: ['GET'])]
    public function list(string $_locale): JsonResponse
    {
        return new JsonResponse(['language' => $_locale]);
    }

    #[Route(['en' => '/offers/{id}/order', 'nl' => '/aanbiedingen/{id}/bestellen'], name: 'offer_order', methods: ['POST'])]
    public function order(string $id): JsonResponse
    {
        return new JsonResponse(['offer' => $id], 201);
    }
}
