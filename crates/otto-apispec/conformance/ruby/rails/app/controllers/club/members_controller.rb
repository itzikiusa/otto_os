module Club
  class MembersController < ApplicationController
    def index
      render json: [{ name: 'Kim' }]
    end

    def rules
      render plain: 'Be kind'
    end
  end
end
