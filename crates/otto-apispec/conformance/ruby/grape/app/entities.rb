module Pond
  module Entities
    class Fish < Grape::Entity
      expose :id, documentation: { type: 'Integer' }
      expose :title, documentation: { type: 'String' }
      expose :price, documentation: { type: 'Float' }
      expose :sold, documentation: { type: 'Boolean' }
      expose :tags, documentation: { type: 'String', is_array: true }
    end
  end
end
