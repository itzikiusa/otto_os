<?php

namespace App\Controller;

use App\Dto\NewSeed;
use App\Dto\SeedFilter;
use Symfony\Bundle\FrameworkBundle\Controller\AbstractController;
use Symfony\Component\HttpFoundation\File\UploadedFile;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\HttpKernel\Attribute\MapQueryString;
use Symfony\Component\HttpKernel\Attribute\MapRequestPayload;
use Symfony\Component\HttpKernel\Attribute\MapUploadedFile;
use Symfony\Component\Routing\Attribute\Route;
use Symfony\Component\Routing\Requirement\Requirement;
use Symfony\Component\Security\Http\Attribute\IsGranted;

#[Route('/api/v1/seeds', name: 'seeds_')]
final class SeedController extends AbstractController
{
    private const SEED = ['id' => 1, 'title' => 'Basil', 'price' => 2.5, 'rare' => false, 'tags' => ['herb']];

    #[Route('', name: 'list', methods: ['GET'])]
    public function list(#[MapQueryString] SeedFilter $filter = new SeedFilter()): JsonResponse
    {
        return $this->json(['seeds' => array_fill(0, min($filter->limit, 2), self::SEED), 'tag' => $filter->tag]);
    }

    #[Route('', name: 'create', methods: 'POST')]
    #[IsGranted('ROLE_MEMBER')]
    public function create(#[MapRequestPayload] NewSeed $seed): JsonResponse
    {
        return $this->json(['id' => 2, 'title' => $seed->title, 'price' => $seed->price ?? 1.5] + self::SEED, Response::HTTP_CREATED);
    }

    // Before {id}, by its priority.
    #[Route('/{word}', name: 'popular', requirements: ['word' => 'popular|new'], methods: ['GET'], priority: 2)]
    public function popular(string $word): JsonResponse
    {
        return $this->json(['word' => $word]);
    }

    #[Route('/{id}', name: 'show', requirements: ['id' => Requirement::DIGITS], methods: ['GET', 'HEAD'])]
    public function show(int $id): JsonResponse
    {
        if (0 === $id) {
            throw $this->createNotFoundException('No such seed.');
        }

        return $this->json(['id' => $id] + self::SEED);
    }

    #[Route('/{id<\d+>}', name: 'rename', methods: ['PATCH'])]
    public function rename(Request $request, int $id): JsonResponse
    {
        $data = $request->toArray();

        return $this->json(['id' => $id, 'title' => $data['title']]);
    }

    #[Route('/{id<\d+>}', name: 'remove', methods: ['DELETE'])]
    #[IsGranted('ROLE_MEMBER')]
    public function remove(int $id): Response
    {
        return new Response(null, Response::HTTP_NO_CONTENT);
    }

    #[Route('/{id<\d+>}/photo', name: 'photo', methods: ['POST'])]
    public function photo(int $id, #[MapUploadedFile] UploadedFile $photo, Request $request): JsonResponse
    {
        return $this->json(['name' => $photo->getClientOriginalName(), 'note' => $request->request->get('note')]);
    }
}
