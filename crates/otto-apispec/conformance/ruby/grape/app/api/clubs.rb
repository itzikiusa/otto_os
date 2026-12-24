module Pond
  class ClubsAPI < Grape::API
    group :clubs do
      segment '/:club_id' do
        get(:members) { [{ name: 'Kim' }] }

        resources :meetings do
          get(':meeting_id') { { club: params[:club_id], meeting: params[:meeting_id] } }
        end
      end
    end
  end
end
