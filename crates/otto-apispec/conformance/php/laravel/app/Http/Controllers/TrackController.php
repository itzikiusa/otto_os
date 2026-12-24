<?php

namespace App\Http\Controllers;

use App\Models\Album;
use App\Models\Track;
use Illuminate\Http\Request;

class TrackController extends Controller
{
    public function show(Album $album, Track $track)
    {
        return ['album' => $album->id, 'track' => $track->slug];
    }

    public function update(Request $request, Album $album, Track $track)
    {
        return ['track' => $track->slug, 'seconds' => $request->integer('seconds')];
    }
}
