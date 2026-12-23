import { Module } from '@nestjs/common';
import { RouterModule } from '@nestjs/core';

import { HealthController } from './health.controller';
import { PilotsController } from './pilots/pilots.controller';
import { PilotsModule } from './pilots/pilots.module';
import { ShipsModule } from './ships/ships.module';
import { HooksController } from './hooks.controller';

@Module({
  imports: [
    ShipsModule,
    PilotsModule,
    RouterModule.register([{ path: 'crew', module: PilotsModule }]),
  ],
  controllers: [HealthController, HooksController],
})
export class AppModule {}
