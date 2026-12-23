<?php

namespace App\Controller;

use App\Enum\Season;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\HttpKernel\Attribute\MapDateTime;
use Symfony\Component\HttpKernel\Attribute\MapQueryParameter;
use Symfony\Component\Routing\Attribute\Route;

class HomeController
{
    #[Route('/', name: 'home', methods: ['GET'], alias: ['index'])]
    public function home(): Response
    {
        return new Response('<h1>Seed library</h1>');
    }

    public function health(): Response
    {
        return new Response('ok', 200, ['Content-Type' => 'text/plain']);
    }

    #[Route('/any', name: 'any')]
    public function echo(Request $request): JsonResponse
    {
        return new JsonResponse(['method' => $request->getMethod()]);
    }

    #[Route('/probe', name: 'probe', methods: ['HEAD', 'OPTIONS'])]
    public function probe(): Response
    {
        return new Response(null, 204);
    }

    #[Route('/news/{page<\d+>?1}', name: 'news', methods: ['GET'])]
    #[Route('/messages/{page}', name: 'messages', requirements: ['page' => '\d+'], methods: ['GET'])]
    public function news(int $page = 1): JsonResponse
    {
        return new JsonResponse(['page' => $page]);
    }

    #[Route('/archive/{!year}', name: 'archive', defaults: ['year' => '2026', 'title' => 'Archive'], methods: ['GET'])]
    public function archive(string $year, string $title): JsonResponse
    {
        return new JsonResponse(['year' => $year, 'title' => $title]);
    }

    #[Route('/seasons/{season}', name: 'season', methods: ['GET'])]
    public function season(Season $season): JsonResponse
    {
        return new JsonResponse(['season' => $season->value]);
    }

    #[Route('/days/{day}', name: 'day', methods: ['GET'])]
    public function day(#[MapDateTime(format: 'Y-m-d')] \DateTimeImmutable $day): JsonResponse
    {
        return new JsonResponse(['day' => $day->format('Y-m-d')]);
    }

    #[Route('/range/{from}-{to}', name: 'range', methods: ['GET'])]
    public function range(string $from, string $to): JsonResponse
    {
        return new JsonResponse([$from, $to]);
    }

    #[Route('/pages/{name}.{_format}', name: 'page', requirements: ['_format' => 'json|html'], format: 'json', methods: ['GET'])]
    public function page(string $name, string $_format): JsonResponse
    {
        return new JsonResponse(['name' => $name, 'format' => $_format]);
    }

    #[Route('/files/{path}', name: 'files', requirements: ['path' => '.+'], methods: ['GET'])]
    public function files(string $path): JsonResponse
    {
        return new JsonResponse(['path' => $path]);
    }

    #[Route('/kinds/{kind}', name: 'kind', requirements: ['kind' => '%app.kinds%'], methods: ['GET'])]
    public function kind(string $kind): JsonResponse
    {
        return new JsonResponse(['kind' => $kind]);
    }

    #[Route('/{_locale}/welcome', name: 'welcome', locale: 'en', requirements: ['_locale' => 'en|nl'], methods: ['GET'])]
    public function welcome(Request $request): JsonResponse
    {
        return new JsonResponse(['locale' => $request->getLocale()]);
    }

    #[Route(path: ['en' => '/about-us', 'nl' => '/over-ons'], name: 'about_us', methods: ['GET'])]
    public function aboutUs(): JsonResponse
    {
        return new JsonResponse(['about' => 'us']);
    }

    #[Route('/small/{number}', name: 'small', condition: "params['number'] < 1000", methods: ['GET'])]
    public function small(int $number): JsonResponse
    {
        return new JsonResponse(['number' => $number]);
    }

    #[Route('/search', name: 'search', methods: ['GET'], stateless: true)]
    public function search(#[MapQueryParameter] string $q, #[MapQueryParameter] int $page = 1): JsonResponse
    {
        return new JsonResponse(['q' => $q, 'page' => $page]);
    }

    #[Route('/tools', name: 'tools', env: 'dev', methods: ['GET'])]
    public function tools(): JsonResponse
    {
        return new JsonResponse(['tools' => true]);
    }

    #[Route('/dashboard', name: 'dashboard', host: '{account}.seeds.example', methods: ['GET'])]
    public function dashboard(string $account): JsonResponse
    {
        return new JsonResponse(['account' => $account]);
    }

    #[Route('/rates', name: 'rates', host: 'partners.example', methods: ['GET'], schemes: ['http', 'https'])]
    public function rates(): JsonResponse
    {
        return new JsonResponse(['rate' => 3.5]);
    }
}
