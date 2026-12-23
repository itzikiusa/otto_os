<?php

namespace App\Dto;

final readonly class Origin
{
    public function __construct(public string $country, public int $year = 2020)
    {
    }
}
