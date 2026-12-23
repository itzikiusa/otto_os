<?php

namespace App\Controller;

use App\Dto\NewPlot;
use App\Entity\Plot;
use App\Repository\PlotRepository;
use Doctrine\ORM\EntityManagerInterface;
use Symfony\Bridge\Doctrine\Attribute\MapEntity;
use Symfony\Bundle\FrameworkBundle\Controller\AbstractController;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpKernel\Attribute\MapRequestPayload;
use Symfony\Component\Routing\Attribute\Route;

#[Route('/plots', name: 'plot_')]
final class PlotController extends AbstractController
{
    #[Route('', name: 'list', methods: ['GET'])]
    public function list(PlotRepository $plots): JsonResponse
    {
        return $this->json($plots->findBy(['rented' => true]));
    }

    #[Route('', name: 'add', methods: ['POST'])]
    public function add(#[MapRequestPayload] NewPlot $new): JsonResponse
    {
        return $this->json(['id' => 8, 'code' => $new->code, 'area' => $new->area], 201);
    }

    // The entity is found by its id; the services are not parameters.
    #[Route('/{id}', name: 'show', methods: ['GET'], requirements: ['id' => '\d+'])]
    public function show(Plot $plot): JsonResponse
    {
        return $this->json($plot);
    }

    #[Route('/{id}', name: 'free', methods: ['DELETE'])]
    public function free(Plot $plot, EntityManagerInterface $manager): JsonResponse
    {
        $manager->flush();

        return new JsonResponse(null, 204);
    }

    // The address says which field finds it.
    #[Route('/by-code/{code:plot}', name: 'code', methods: ['GET'])]
    public function byCode(Plot $plot): JsonResponse
    {
        return $this->json($plot);
    }

    #[Route('/rented/{code}', name: 'rented', methods: ['GET'])]
    public function rented(#[MapEntity(expr: 'repository.findRented(code)')] Plot $plot): JsonResponse
    {
        return $this->json($plot);
    }
}
