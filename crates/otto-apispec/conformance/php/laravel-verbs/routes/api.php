<?php

use App\Http\Controllers\PlantaController;
use Illuminate\Support\Facades\Route;

Route::apiResource('plantas', PlantaController::class)->only(['index', 'show']);
Route::post(env('APP_HOOK_PATH'), fn () => response()->noContent());
