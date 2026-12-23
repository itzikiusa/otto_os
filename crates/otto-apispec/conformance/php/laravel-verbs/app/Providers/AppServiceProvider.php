<?php

namespace App\Providers;

use Illuminate\Support\Facades\Route;
use Illuminate\Support\ServiceProvider;

class AppServiceProvider extends ServiceProvider
{
    public function boot(): void
    {
        // Both hold for every resource of the application.
        Route::resourceVerbs([
            'create' => 'crear',
            'edit' => 'editar',
        ]);
        Route::resourceParameters(['arboles' => 'arbol']);
    }
}
