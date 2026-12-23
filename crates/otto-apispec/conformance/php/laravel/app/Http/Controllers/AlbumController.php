<?php

namespace App\Http\Controllers;

use App\Http\Requests\StoreAlbumRequest;
use App\Http\Resources\AlbumResource;
use App\Models\Album;
use Illuminate\Http\JsonResponse;
use Illuminate\Http\Request;
use Illuminate\Routing\Attributes\Controllers\Middleware;

#[Middleware('token', only: ['store', 'destroy'])]
class AlbumController extends Controller
{
    public function index(Request $request)
    {
        $limit = $request->integer('limit', 10);

        return response()->json([
            'albums' => array_fill(0, min($limit, 2), Album::sample()),
            'tag' => $request->query('tag'),
        ]);
    }

    public function store(StoreAlbumRequest $request): JsonResponse
    {
        $data = $request->validated();

        return (new AlbumResource(Album::sample(['id' => 2, ...$data])))->response()->setStatusCode(201);
    }

    public function show(Album $album): AlbumResource
    {
        return new AlbumResource($album);
    }

    public function update(Request $request, Album $album)
    {
        $validated = $request->validate(['title' => 'required|string']);

        return new AlbumResource($album->fill($validated));
    }

    public function destroy(Album $album)
    {
        return response()->noContent();
    }

    public function cover(Request $request, Album $album)
    {
        $request->validate(['cover' => 'required|file']);

        return ['name' => $request->file('cover')->getClientOriginalName(), 'note' => $request->input('note')];
    }
}
