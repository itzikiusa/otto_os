module Pond
  class FishAPI < Grape::API
    SAMPLE = { id: 1, title: 'Koi', price: 2.5, sold: false, tags: ['gold'] }.freeze

    helpers LoginHelpers

    resource :fish do
      desc 'All fish', success: { model: Entities::Fish }, is_array: true
      params do
        optional :limit, type: Integer, default: 10, values: 1..50
        optional :tag, type: String
      end
      get do
        present [SAMPLE] * [params[:limit], 2].min, with: Entities::Fish
      end

      desc 'Add a fish' do
        detail 'Only members add fish'
        success Entities::Fish
        failure [[400, 'Bad fish'], [401, 'Login needed']]
      end
      params do
        requires :title, type: String, desc: 'Its name'
        optional :price, type: Float
        optional :tags, type: Array[String]
        optional :origin, type: Hash do
          requires :country, type: String
          optional :year, type: Integer
        end
      end
      post do
        require_login!
        present SAMPLE.merge(id: 2, title: params[:title]), with: Entities::Fish
      end

      params do
        requires :id, type: Integer
      end
      route_param :id do
        desc 'One fish'
        get do
          error!({ error: 'no such fish' }, 404) if params[:id].zero?
          present SAMPLE.merge(id: params[:id]), with: Entities::Fish
        end

        params do
          requires :title, type: String
        end
        patch do
          present SAMPLE.merge(id: params[:id], title: declared(params)[:title]), with: Entities::Fish
        end

        delete do
          require_login!
          status 204
          body false
        end

        params do
          requires :photo, type: File
          optional :note, type: String
        end
        put :photo do
          { name: params[:photo][:filename], note: params[:note] }
        end
      end
    end
  end
end
