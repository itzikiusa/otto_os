<?php

namespace App\Controller;

use App\Entity\Harvest;
use App\Entity\Plot;
use Symfony\Bridge\Doctrine\Attribute\MapEntity;
use Symfony\Bundle\FrameworkBundle\Controller\AbstractController;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\Routing\Attribute\Route;

final class HarvestController extends AbstractController
{
    #[Route('/plots/{plotId}/harvests/{harvestId}', name: 'harvest', methods: ['GET'])]
    public function show(#[MapEntity(id: 'plotId')] Plot $plot, #[MapEntity(id: 'harvestId')] Harvest $harvest): JsonResponse
    {
        return $this->json(['plot' => $plot->id, 'crop' => $harvest->crop]);
    }

    #[Route('/owners/{code}', name: 'owner', methods: ['GET'])]
    public function owner(string $code, #[MapEntity(mapping: ['code' => 'code'])] ?Plot $plot = null): JsonResponse
    {
        return $this->json(['code' => $code, 'known' => $plot !== null]);
    }

    public function hook(): Response
    {
        return new Response(null, 204);
    }
}
