import vine from '@vinejs/vine'

export const createPlotValidator = vine.create({
  name: vine.string().trim().minLength(1),
  area: vine.number().optional(),
  soil: vine.enum(['sand', 'clay']).optional(),
})

export const changePlotValidator = vine.create({
  name: vine.string(),
})

export const listPlotsValidator = vine.create({
  limit: vine.number().withoutDecimals().optional(),
  tag: vine.string().optional(),
})
