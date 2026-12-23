<?php

namespace App\Dto;

final class NewPlot
{
    public function __construct(
        public string $code,
        public float $area = 25.0,
    ) {
    }
}
