<?php

use App\Http\Controllers\StaffController;
use Illuminate\Support\Facades\Route;

Route::controller(StaffController::class)->group(function () {
    Route::get('/session', 'session')->name('session');
    Route::delete('/cache/{region}', 'dropCache')->name('cache');
});
Route::get('/open', fn () => 'open')->withoutMiddleware('staff');
