<?php

namespace App\Entity;

use App\Repository\PlotRepository;
use Doctrine\ORM\Mapping as ORM;

#[ORM\Entity(repositoryClass: PlotRepository::class)]
class Plot
{
    #[ORM\Id]
    #[ORM\GeneratedValue]
    #[ORM\Column]
    public ?int $id = null;

    #[ORM\Column(length: 20, unique: true)]
    public string $code = '';

    #[ORM\Column]
    public float $area = 0.0;

    #[ORM\Column]
    public bool $rented = false;
}
