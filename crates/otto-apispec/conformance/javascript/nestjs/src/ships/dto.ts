import { ApiProperty, ApiPropertyOptional, IntersectionType, OmitType, PartialType, PickType } from '@nestjs/swagger';
import { Type } from 'class-transformer';
import { IsArray, IsEnum, IsInt, IsOptional, IsString, MaxLength, Min, ValidateNested } from 'class-validator';

export enum ShipKind {
  Cargo = 'cargo',
  Tanker = 'tanker',
  Ferry = 'ferry',
}

export class DimensionsDto {
  @ApiProperty({ minimum: 1 })
  @IsInt()
  @Min(1)
  length: number;

  @ApiProperty()
  beam: number;
}

export class CreateShipDto {
  @ApiProperty({ maxLength: 60, example: 'Aurora' })
  @IsString()
  @MaxLength(60)
  name: string;

  @ApiProperty({ enum: ShipKind, enumName: 'ShipKind' })
  @IsEnum(ShipKind)
  kind: ShipKind;

  @ApiProperty({ type: DimensionsDto })
  @ValidateNested()
  @Type(() => DimensionsDto)
  dimensions: DimensionsDto;

  @ApiPropertyOptional({ type: [String] })
  @IsOptional()
  @IsArray()
  flags?: string[];
}

export class UpdateShipDto extends PartialType(CreateShipDto) {}
export class ShipNameDto extends PickType(CreateShipDto, ['name'] as const) {}

class Stamps {
  @ApiProperty({ type: String, format: 'date-time' })
  createdAt: Date;
}

export class ShipDto extends IntersectionType(OmitType(CreateShipDto, ['flags'] as const), Stamps) {
  @ApiProperty()
  id: number;
}

export class ListShipsQuery {
  @ApiPropertyOptional({ enum: ShipKind, enumName: 'ShipKind' })
  @IsOptional()
  @IsEnum(ShipKind)
  kind?: ShipKind;

  @ApiPropertyOptional({ default: 1, minimum: 1 })
  @IsOptional()
  @Type(() => Number)
  @IsInt()
  page = 1;
}
