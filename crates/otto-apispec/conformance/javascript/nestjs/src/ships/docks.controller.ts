import { Controller, Delete, Get, Param, UseGuards } from '@nestjs/common';
import { ApiBearerAuth } from '@nestjs/swagger';

import { TokenGuard } from '../auth.guard';

abstract class ReadController {
  @Get()
  list(): string[] {
    return ['north'];
  }
}

@Controller({ path: ['docks', 'piers'], version: ['1', '2'] })
@UseGuards(TokenGuard)
@ApiBearerAuth()
export class DocksController extends ReadController {
  @Get(':dock/berths/:berth')
  berth(@Param('dock') dock: string, @Param('berth') berth: string) {
    return { dock, berth };
  }

  @Delete('/:dock/')
  close(@Param('dock') dock: string) {
    return { dock };
  }
}
