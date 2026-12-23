require_relative 'boot'

require 'rails'
require 'active_model/railtie'
require 'action_controller/railtie'

Bundler.require(*Rails.groups)

module Orchard
  class Application < Rails::Application
    config.load_defaults 8.1

    # Without pages: resources have no "new" and no "edit".
    config.api_only = true
  end
end
