<?php

namespace App\Http\Controllers;

use App\Models\Album;
use Illuminate\Http\Request;

class PhotoController extends Controller
{
    public function index(Album $album)
    {
        return ['album' => $album->id, 'photos' => []];
    }

    public function create(Album $album)
    {
        return 'a form';
    }

    public function store(Request $request, Album $album)
    {
        return ['album' => $album->id, 'name' => $request->input('name')];
    }

    public function show(string $photo)
    {
        return ['photo' => $photo];
    }

    public function edit(string $photo)
    {
        return "a form for $photo";
    }

    public function update(Request $request, string $photo)
    {
        return ['photo' => $photo, 'name' => $request->input('name')];
    }

    public function destroy(string $photo)
    {
        return response()->noContent();
    }
}
