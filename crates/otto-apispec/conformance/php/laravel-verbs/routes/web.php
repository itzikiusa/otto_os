<?php

use App\Http\Controllers\PlantaController;
use App\Http\Controllers\RiegoController;
use Illuminate\Support\Facades\Route;

Route::resource('plantas', PlantaController::class);
Route::resource('arboles', PlantaController::class)->only(['show', 'edit']);
Route::singleton('riego', RiegoController::class)->creatable();
