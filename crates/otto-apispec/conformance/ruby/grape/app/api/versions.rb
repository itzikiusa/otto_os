module Pond
  class Feeding2 < Grape::API
    version 'v2', using: :path

    get(:feedings) { { version: 2 } }
  end

  class Feeding1 < Grape::API
    version 'v1', 'v2', using: :path

    get(:feedings) { { version: 1 } }
    get(:pellets) { { grams: 5 } }
  end

  class Weather < Grape::API
    version 'v1', using: :header, vendor: 'pond'

    get(:weather) { { sun: true } }
  end

  class Tides < Grape::API
    version 'v1', using: :param, parameter: 'ver'

    get(:tides) { { high: false } }
  end
end
