module Pond
  # Mounted in two places, once with a further route.
  class NotesAPI < Grape::API
    namespace :notes do
      get do
        [{ about: configuration[:about], text: 'calm' }]
      end

      params do
        requires :text, type: String
      end
      post do
        { text: params[:text] }
      end

      given configuration[:with_count] do
        get :count do
          { count: 1 }
        end
      end
    end
  end
end
