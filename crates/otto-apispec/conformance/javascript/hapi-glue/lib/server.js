'use strict';

const Glue = require('@hapi/glue');

const manifest = require('./manifest');

exports.init = () => Glue.compose(manifest, { relativeTo: __dirname });
