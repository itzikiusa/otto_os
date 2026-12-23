import { Module } from '@nestjs/common';

import { PilotsController } from './pilots.controller';

@Module({ controllers: [PilotsController] })
export class PilotsModule {}
