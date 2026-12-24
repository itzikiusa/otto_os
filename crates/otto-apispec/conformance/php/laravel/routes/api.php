<?php

use App\Http\Controllers\AlbumController;
use App\Http\Controllers\PhotoController;
use App\Http\Controllers\ProfileController;
use App\Http\Controllers\SearchController;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\Route;

// Before the resource, or {album} takes it.
Route::get('albums/popular', fn () => ['popular' => true]);
Route::apiResource('albums', AlbumController::class);
Route::post('albums/{album}/cover', [AlbumController::class, 'cover'])->whereNumber('album');

Route::resource('albums.photos', PhotoController::class)->shallow()->except(['edit']);
Route::apiResources([
    'drafts.photos' => PhotoController::class,
], ['only' => ['index']]);
Route::resource('pictures', PhotoController::class)->only(['show', 'destroy'])->parameters(['pictures' => 'photo'])->names(['show' => 'pictures.view']);

Route::singleton('profile', ProfileController::class)->creatable();
Route::apiSingleton('members.badge', ProfileController::class);

Route::get('/search', SearchController::class);
Route::post('/orders', function (Request $request) {
    ['guest' => $guest, 'prints' => $prints] = $request->all();

    return ['guest' => $guest, 'prints' => (int) $prints];
})->middleware('token');
Route::post(env('APP_HOOK_PATH'), fn () => response()->noContent());
