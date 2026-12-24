<?php

use App\Enums\Category;
use App\Http\Controllers\PhotoController;
use App\Http\Controllers\TrackController;
use App\Models\Album;
use App\Models\Track;
use Illuminate\Support\Facades\Route;

Route::get('/', function () {
    return '<h1>Photo club</h1>';
})->name('home');
Route::view('/about', 'about', ['club' => 'Photo club']);
Route::redirect('/here', '/there');
Route::permanentRedirect('/old', '/');

Route::match(['put', 'post'], '/echo', fn () => ['method' => request()->method()]);
Route::any('/any', fn () => ['method' => request()->method()]);
Route::options('/probe', fn () => response()->noContent());

// Parameters.
Route::get('/posts/{post}/comments/{comment}', fn (string $postId, string $commentId) => [$postId, $commentId]);
Route::get('/user/{name?}', fn (?string $name = 'Kim') => ['name' => $name]);
Route::get('/years/{year}', fn (string $year) => ['year' => $year]);
Route::get('/codes/{id}/{slug}', fn (string $id, string $slug) => [$id, $slug])->where(['id' => '[0-9]+', 'slug' => '[a-z]+']);
Route::get('/chips/{chip}', fn (string $chip) => ['chip' => $chip])->whereUuid('chip');
Route::get('/kinds/{kind}', fn (string $kind) => ['kind' => $kind])->whereIn('kind', ['colour', 'grey']);
Route::get('/files/{path}', fn (string $path) => ['path' => $path])->where('path', '.*');
Route::get('/range/{from}-{to}', fn (string $from, string $to) => [$from, $to]);
Route::get('/categories/{category}', fn (Category $category) => ['category' => $category->value]);
Route::get('/shelves/{shelf}', fn (Album $shelf) => ['title' => $shelf->title]);
Route::get('/albums/{album:slug}', fn (Album $album) => ['id' => $album->id])->missing(fn () => abort(404));

// A track is looked up below its album.
Route::resource('records.tracks', TrackController::class)->only(['show', 'update'])->parameters(['records' => 'album'])->scoped(['track' => 'slug']);
Route::scopeBindings()->group(function () {
    Route::get('/albums/{album}/tracks/{track}/length', fn (Album $album, Track $track) => ['seconds' => $track->seconds]);
});
Route::get('/albums/{album}/sleeve/{track:slug}', fn (Album $album, Track $track) => ['track' => $track->slug])->withoutScopedBindings()->missing(fn () => abort(404));

Route::prefix('club')->name('club.')->group(function () {
    Route::get('/', fn () => 'club');
    Route::middleware(['token'])->group(function () {
        Route::get('/members', fn () => [['name' => 'Kim']]);
    });
    Route::group(['prefix' => 'rooms', 'as' => 'rooms.'], function () {
        Route::get('/{room}', fn (string $room) => ['room' => $room]);
    });
});

Route::domain('{account}.club.example')->group(function () {
    Route::get('/dashboard', fn (string $account) => ['account' => $account !== '']);
});
Route::domain('partners.example')->get('/rates', fn () => ['rate' => 3.5]);

foreach (['prints', 'frames'] as $ware) {
    Route::get("/wares/$ware", fn () => ['ware' => $ware]);
}
Route::get(env('FEED_PATH', '/feed.xml'), fn () => response('<rss></rss>', 200, ['Content-Type' => 'text/xml']));

Route::fallback(fn () => response()->json(['error' => 'not found'], 404));
