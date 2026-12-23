import { Body, Controller, Delete, Get, Headers, HttpCode, HttpStatus, NotFoundException, Param, ParseIntPipe, Patch, Post, Put, Query, Sse, UploadedFile, UseGuards, UseInterceptors, Version } from '@nestjs/common';
import { FileInterceptor } from '@nestjs/platform-express';
import { ApiBearerAuth, ApiBody, ApiConsumes, ApiCreatedResponse, ApiHeader, ApiNotFoundResponse, ApiOkResponse, ApiOperation, ApiParam, ApiQuery, ApiSecurity, ApiTags } from '@nestjs/swagger';
import { EMPTY, type Observable } from 'rxjs';

import { Auth, TokenGuard } from '../auth.guard';
import { CreateShipDto, ListShipsQuery, ShipDto, ShipKind, ShipNameDto, UpdateShipDto } from './dto';

export const SHIPS = 'ships';

@ApiTags('ships')
@Controller(SHIPS)
export class ShipsController {
  @Get()
  @ApiOkResponse({ type: [ShipDto] })
  findAll(@Query() query: ListShipsQuery, @Query('sort') sort?: string): Promise<ShipDto[]> {
    return Promise.resolve([{ id: 1, name: sort ?? 'Aurora', kind: query.kind ?? ShipKind.Cargo, dimensions: { length: 90, beam: 12 }, createdAt: new Date(query.page) }]);
  }

  @Post()
  @Auth('captain')
  @ApiCreatedResponse({ type: ShipDto })
  create(@Body() body: CreateShipDto): ShipDto {
    return { id: 1, createdAt: new Date(), ...body };
  }

  @Get(['search', 'find'])
  @ApiQuery({ name: 'q', required: true })
  search(@Query('q') q: string) {
    return { q };
  }

  @Sse('live')
  live(): Observable<MessageEvent> {
    return EMPTY;
  }

  @Get(':shipId')
  @ApiOperation({ summary: 'One ship', deprecated: true })
  @ApiOkResponse({ type: ShipDto })
  @ApiNotFoundResponse({ description: 'No such ship' })
  findOne(@Param('shipId', ParseIntPipe) shipId: number): ShipDto {
    if (shipId === 0) throw new NotFoundException();
    return { id: shipId, name: 'Aurora', kind: ShipKind.Ferry, dimensions: { length: 90, beam: 12 }, createdAt: new Date(0) };
  }

  @Version('2')
  @Get(':shipId')
  findOneV2(@Param('shipId', ParseIntPipe) shipId: number) {
    return { shipId };
  }

  @Put(':shipId')
  @UseGuards(TokenGuard)
  @ApiBearerAuth()
  replace(@Param('shipId') shipId: number, @Body() body: CreateShipDto) {
    return body;
  }

  @Patch(':shipId')
  @ApiSecurity('pilot')
  update(@Param() params: { shipId: string }, @Body() body: UpdateShipDto) {
    return body;
  }

  @Patch(':shipId/name')
  @ApiParam({ name: 'shipId', type: Number })
  rename(@Body() { name }: ShipNameDto, @Headers('x-reason') reason: string) {
    return { name, reason };
  }

  @Delete(':shipId')
  @HttpCode(HttpStatus.NO_CONTENT)
  remove(@Param('shipId') shipId: number): void {}

  @Post(':shipId/papers')
  @UseInterceptors(FileInterceptor('paper'))
  @ApiConsumes('multipart/form-data')
  @ApiHeader({ name: 'X-Batch', required: false })
  @ApiBody({ schema: { type: 'object', properties: { paper: { type: 'string', format: 'binary' } } } })
  upload(@Param('shipId') shipId: number, @UploadedFile() file: Express.Multer.File) {
    return { name: file?.originalname };
  }

  @Get(':shipId/tree/*path')
  tree(@Param('shipId') shipId: number, @Param('path') path: string) {
    return { path };
  }
}
