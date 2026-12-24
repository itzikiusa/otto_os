<?php

namespace App\Providers;

use App\Models\Album;
use Illuminate\Http\Resources\Json\JsonResource;
use Illuminate\Support\Facades\Route;
use Illuminate\Support\ServiceProvider;

class AppServiceProvider extends ServiceProvider
{
    public function boot(): void
    {
        JsonResource::withoutWrapping();

        // Holds for every {year}.
        Route::pattern('year', '[0-9]{4}');
        Route::bind('shelf', fn (string $value) => new Album(['id' => 7, 'title' => $value]));
    }
}
