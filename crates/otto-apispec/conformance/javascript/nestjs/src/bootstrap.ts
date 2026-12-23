import { RequestMethod, ValidationPipe, VersioningType } from '@nestjs/common';
import { NestFactory } from '@nestjs/core';
import { DocumentBuilder, SwaggerModule } from '@nestjs/swagger';

import { AppModule } from './app.module';

export async function createApp() {
  const app = await NestFactory.create(AppModule, { logger: ['error', 'warn'] });
  app.setGlobalPrefix('api', { exclude: ['health', { path: 'metrics', method: RequestMethod.GET }] });
  app.enableVersioning({ type: VersioningType.URI, defaultVersion: '1' });
  app.useGlobalPipes(new ValidationPipe({ transform: true }));
  return app;
}

export function describe(app: Awaited<ReturnType<typeof createApp>>) {
  const config = new DocumentBuilder().setTitle('Harbor').setVersion('3.1').addBearerAuth().addApiKey({ type: 'apiKey', name: 'X-Pilot-Key', in: 'header' }, 'pilot').build();
  return SwaggerModule.createDocument(app, config);
}
