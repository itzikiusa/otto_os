import { Module } from '@nestjs/common';

import { DocksController } from './docks.controller';
import { ShipsController } from './ships.controller';

@Module({ controllers: [ShipsController, DocksController] })
export class ShipsModule {}
